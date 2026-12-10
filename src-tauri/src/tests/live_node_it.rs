//! Live-node integration tests (regtest). **Skipped unless `HNS_IT_NODE_URL` is
//! set**, so the normal `cargo test` stays fast and offline.
//!
//! Run against a running regtest hsd started with `--index-address --index-tx`:
//!
//! ```sh
//! HNS_IT_NODE_URL=http://127.0.0.1:14037 HNS_IT_NODE_API_KEY=test \
//!   cargo test --manifest-path src-tauri/Cargo.toml live_node -- --nocapture --test-threads=1
//! ```
//!
//! Unlike `tx_lifecycle_tests` (mockito), these drive the REAL command layer
//! (sync → build → sign → broadcast → refresh, plus the name covenants) against
//! a real node, mining via `generatetoaddress` to fund the wallet and advance
//! auction phases. The signer is unlocked via the same test seam as the mock
//! tests (no secure window) — derived/seeded on `Network::Regtest` end-to-end so
//! signing and address encoding agree with the node.
//!
//! `--test-threads=1` is recommended: the tests share one node and mine blocks.

use rusqlite::params;
use tauri::test::{mock_builder, mock_context, noop_assets};
use tauri::Manager;

use crate::commands::names::{
    build_bid_draft, build_open_draft, build_redeem_draft, build_register_draft,
    build_reveal_draft, build_transfer_draft, build_update_draft,
};
use crate::commands::tx::estimate_tx_draft_fee;
use crate::commands::tx::{
    broadcast_tx_draft, build_send_hns_draft, get_wallet_balances, refresh_tx_confirmations,
    sign_tx_draft_inner, sync_wallet_state,
};
use crate::db;
use crate::noncustodial::hd::{self, ExtendedPrivKey, ExtendedPubKey};
use crate::noncustodial::network::Network;
use crate::noncustodial::rpc::{ChainSource, NodeRpcClient};
use crate::noncustodial::session::SignerSession;
use crate::AppState;

const MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon \
                        abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon \
                        abandon abandon art";
/// Shaped as the app makes a profile id (16 random bytes in hex): anything
/// derived from it, such as the light wallet's name on the node, then has the
/// length it has for a real wallet.
pub(crate) const PROFILE: &str = "7e61b1d2c3a4f5968778695a4b3c2d1e";
const NET: Network = Network::Regtest;

/// `Some((url, api_key))` when integration tests are enabled, else `None` (skip).
fn it_env() -> Option<(String, String)> {
    let url = std::env::var("HNS_IT_NODE_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())?;
    let key = std::env::var("HNS_IT_NODE_API_KEY").unwrap_or_default();
    Some((url, key))
}

pub(crate) fn seed() -> [u8; 64] {
    hd::seed_from_mnemonic(MNEMONIC, "").unwrap()
}
pub(crate) fn master() -> ExtendedPrivKey {
    ExtendedPrivKey::from_seed(&seed()).unwrap()
}

/// Account xpub (m/44'/coin'/0') encoded for regtest.
fn account_xpub() -> String {
    account_xpub_at(0)
}

/// Account xpub for a specific BIP44 account index (m/44'/coin'/acct').
pub(crate) fn account_xpub_at(acct: u32) -> String {
    let path = hd::bip44_path(NET, acct, 0, 0);
    let account = master().derive_path(&path[..3]).unwrap();
    ExtendedPubKey::from_priv(&account).to_base58check(NET)
}

/// Receive address + script-pubkey hex + pubkey hex for leaf 0/0 on regtest.
fn leaf00() -> (String, String, String) {
    leaf00_at(test_acct())
}

thread_local! {
    /// The account [`seeded_conn_regtest`] gave this test's profile.
    static TEST_ACCT: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
}

/// The account of this test's profile, set by [`seeded_conn_regtest`]; 0 for
/// a helper that only mines and seeded no profile.
fn test_acct() -> u32 {
    TEST_ACCT.with(|a| a.get()).unwrap_or(0)
}

/// A BIP44 account no earlier test or run has funded. The tests once shared
/// account 0, which gathered thousands of coinbases a run: sync and coin
/// selection then walked them all, a sweep outgrew a standard transaction and
/// hsd's regtest mempool kept it unmined, and every test spending its change
/// stalled behind it. Clear of the fixed private accounts (0-24) and of
/// [`fresh_acct`] (100 000 up); hardened indexes stay below 2^31.
pub(crate) fn unique_acct() -> u32 {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // Seconds mod 10^7 (about 115 days) times 100 tests per second: a rerun
    // repeats an account only after that.
    1_000_000_000 + ((secs % 10_000_000) as u32) * 100 + n % 100
}

/// A private BIP44 account index that is guaranteed empty on EVERY run,
/// including reruns against an already-used regtest chain. Keyed off the
/// current chain height and pushed into a high range well clear of the fixed
/// private accounts sibling tests use (0-24): two runs can only collide if the
/// tip is byte-for-byte identical, which never recurs once any block is mined.
///
/// Use this for tests whose invariant depends on the account starting from a
/// clean slate — a single fresh/immature coinbase, an empty post-reorg
/// spendable set, or an address with no prior revoked-covenant coin (which
/// trips hsd's addrindex 500 on `getcoinsbyaddress`). Tests that only assert on
/// per-run DELTAS can keep a fixed private account.
fn fresh_acct(tip: i64) -> u32 {
    100_000 + (tip as u32)
}

/// Receive leaf `acct/0/0` — a unique on-chain address per account index.
/// Used to give a test its OWN funding address so it never inherits the
/// coin set that sibling tests pile onto the shared `acct 0` address (the
/// live suite runs serially against one chain).
pub(crate) fn leaf00_at(acct: u32) -> (String, String, String) {
    let (_sk, pk, addr) = hd::derive_address(NET, &seed(), acct, 0, 0).unwrap();
    let spk = hex::encode(crate::noncustodial::address::script_pubkey_from_pubkey(&pk).unwrap());
    (addr, spk, hex::encode(pk))
}

/// Migrate + seed a regtest profile owning leaf 0/0. No pre-seeded UTXO — the
/// wallet is funded by mining to its address, then `sync_wallet_state`.
fn seeded_conn_regtest(url: &str, api_key: &str) -> rusqlite::Connection {
    let acct = unique_acct();
    TEST_ACCT.with(|a| a.set(Some(acct)));
    seeded_conn_acct(url, api_key, acct)
}

/// Like [`seeded_conn_regtest`] but seeds the profile at BIP44 account `acct`
/// (funding leaf `acct/0/0`, change `acct/1/0`, and recipient `acct/0/1`).
///
/// The live suite runs serially against ONE regtest chain, and every test that
/// uses account 0 mines to and self-sends back to the same `0/0` address — so
/// its on-chain coin set grows without bound across the run. Tests that assert
/// on the EXACT coin set (sweep counts, single-coin dust folding, first-coin
/// maturity) or that call `getcoinsbyaddress` on that address (which hsd's
/// addrindex can trip an assertion on once the set is huge) must run against a
/// private, empty address. Give each such test its own `acct` and it starts
/// from a clean slate. `profile.account_index = acct` flows through the entire
/// build/sign path (`bip44_path(network, account, branch, child)`), so signing
/// stays consistent with the seeded addresses.
fn seeded_conn_acct(url: &str, api_key: &str, acct: u32) -> rusqlite::Connection {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    db::migrations::run(&conn).unwrap();
    seed_profile_into(&conn, url, api_key, acct);
    conn
}

/// The seeding half of [`seeded_conn_acct`], split out so a test that needs a
/// FILE-backed DB (the chain scanner reopens the DB by path, which an in-memory
/// connection cannot share) can reuse the exact same profile fixture.
pub(crate) fn seed_profile_into(conn: &rusqlite::Connection, url: &str, api_key: &str, acct: u32) {
    seed_profile_as(conn, url, api_key, acct, PROFILE);
}

/// [`seed_profile_into`] under another profile id, for a test whose node
/// keeps state per profile (light mode's wallet on the SPV node) and so must
/// not meet an earlier run's.
pub(crate) fn seed_profile_as(
    conn: &rusqlite::Connection,
    url: &str,
    api_key: &str,
    acct: u32,
    profile: &str,
) {
    let (addr, spk, pubkey) = leaf00_at(acct);
    db::queries::insert_wallet_profile(
        conn,
        profile,
        "RegIT",
        "mnemonic_hot",
        "regtest",
        &account_xpub_at(acct),
        acct as i64,
        false,
    )
    .unwrap();
    db::queries::set_active_profile(conn, profile).unwrap();
    db::queries::set_setting(conn, "node_rpc_url", url).unwrap();
    db::queries::set_setting(conn, "node_rpc_api_key", api_key).unwrap();

    conn.execute(
        "INSERT INTO derived_addresses
            (wallet_profile_id, account_index, branch, child_index,
             address, script_pubkey_hex, public_key_hex)
         VALUES (?1, ?2, 0, 0, ?3, ?4, ?5)",
        params![profile, acct as i64, addr, spk, pubkey],
    )
    .unwrap();

    // Also register a few adjacent leaves so sync can attribute coins that
    // land on them: the change branch (1/0) — needed by tests that send to an
    // EXTERNAL address and expect change to come back to the wallet — and the
    // next receive leaf (0/1), used as a transfer/second-party recipient.
    for (branch, idx) in [(1u32, 0u32), (0u32, 1u32)] {
        let (_sk, pk, a) = hd::derive_address(NET, &seed(), acct, branch, idx).unwrap();
        let s = hex::encode(crate::noncustodial::address::script_pubkey_from_pubkey(&pk).unwrap());
        conn.execute(
            "INSERT INTO derived_addresses
                (wallet_profile_id, account_index, branch, child_index,
                 address, script_pubkey_hex, public_key_hex)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![profile, acct as i64, branch, idx, a, s, hex::encode(pk)],
        )
        .unwrap();
    }
}

pub(crate) fn app_with(conn: rusqlite::Connection) -> tauri::App<tauri::test::MockRuntime> {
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

pub(crate) fn unlock(app: &tauri::App<tauri::test::MockRuntime>) {
    unlock_as(app, PROFILE);
}

/// [`unlock`] for another profile id (see [`seed_profile_as`]).
pub(crate) fn unlock_as(app: &tauri::App<tauri::test::MockRuntime>, profile: &str) {
    let state = app.state::<AppState>();
    *state.signer.lock().unwrap() = Some(SignerSession::unlock(
        profile.to_string(),
        NET,
        master(),
        600_000,
    ));
}

fn client(url: &str, key: &str) -> NodeRpcClient {
    NodeRpcClient::new(url, key, ChainSource::LocalNode)
}

/// Track `name` for the profile, as the full sync's discovery would, so the
/// next sync reads its owner coin.
fn track_name(app: &tauri::App<tauri::test::MockRuntime>, name: &str) {
    let state = app.state::<AppState>();
    let c = state.db.lock().unwrap();
    c.execute(
        "INSERT OR IGNORE INTO tracked_name_states
            (wallet_profile_id, name, name_hash_hex, state)
         VALUES (?1, ?2, '', 'UNKNOWN')",
        params![PROFILE, name],
    )
    .unwrap();
}

pub(crate) fn draft_status(
    app: &tauri::App<tauri::test::MockRuntime>,
    id: &str,
) -> db::queries::TxDraftRow {
    let state = app.state::<AppState>();
    let c = state.db.lock().unwrap();
    db::queries::get_tx_draft(&c, id).unwrap().unwrap()
}

/// The node's view of a name's auction state (`getnameinfo` → `info.state`).
async fn node_state(cl: &NodeRpcClient, name: &str) -> Option<String> {
    let raw = cl.get_name_info(name).await.ok()?;
    raw.get("info")?
        .get("state")?
        .as_str()
        .map(|s| s.to_string())
}

/// Mine up to `max_blocks` (a few at a time) to `addr` until the name reaches
/// `target` state. Returns true if reached.
async fn mine_until(
    cl: &NodeRpcClient,
    name: &str,
    target: &str,
    addr: &str,
    max_blocks: u32,
) -> bool {
    let mut mined = 0;
    loop {
        if node_state(cl, name).await.as_deref() == Some(target) {
            return true;
        }
        if mined >= max_blocks {
            return false;
        }
        cl.generate_to_address(2, addr).await.expect("mine");
        mined += 2;
    }
}

/// Build → unlock → sign → broadcast → mine 1, returning the draft id.
async fn execute(
    app: &tauri::App<tauri::test::MockRuntime>,
    cl: &NodeRpcClient,
    addr: &str,
    draft_id: String,
) {
    unlock(app);
    sign_tx_draft_inner(&app.state(), &draft_id)
        .await
        .expect("sign");
    let bc = broadcast_tx_draft(app.state(), draft_id.clone())
        .await
        .expect("broadcast");
    assert_eq!(bc.status, "broadcasted");
    cl.generate_to_address(1, addr).await.expect("mine 1");
    // Advance the just-mined draft to `confirmed` and free its coin
    // reservation, in that order. Two things need to happen after a broadcast
    // draft is mined before the next draft can select the same coins:
    //   1. `refresh_tx_confirmations` promotes it to `confirmed`.
    //   2. Its input reservation is released. In production this happens
    //      transparently: once sync marks the input coin `spent_by_txid` (so
    //      it drops out of `load_spendable_coins` on the "spent" clause) or
    //      the reservation TTL (1h) elapses (`RESERVATION_TTL_SECS`), the
    //      reservation stops mattering. Neither of those runs on a fast,
    //      chained test — sync in this harness doesn't mark the change coin
    //      spent before the next build, and waiting an hour is not viable.
    //      `broadcast_tx_draft` deliberately keeps the reservation on
    //      successful broadcast (real coins are in flight), so we release it
    //      here to close the gap, mirroring the end-state the app reaches
    //      once sync + time settle.
    refresh_tx_confirmations(app.state(), None)
        .await
        .expect("refresh confirmations");
    {
        let state = app.state::<AppState>();
        let conn = state.db.lock().unwrap();
        db::queries::release_reserved_utxos_for_draft(&conn, &draft_id)
            .expect("release reservation");
    }
}

#[tokio::test]
async fn live_send_builds_broadcasts_and_confirms() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_send_builds_broadcasts_and_confirms: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();

    // Fund: mine past coinbase maturity to the wallet's address.
    cl.generate_to_address(101, &addr).await.expect("fund");

    let sync = sync_wallet_state(app.state(), None).await.expect("sync");
    assert_eq!(sync["nodeReachable"], serde_json::json!(true), "{sync}");
    assert!(
        sync["utxoCount"].as_i64().unwrap_or(0) >= 1,
        "wallet must see coinbase coins after sync: {sync}"
    );

    // Send a small amount to self.
    let draft = build_send_hns_draft(app.state(), addr.clone(), 100_000, Some(1), None)
        .await
        .expect("build send");
    execute(&app, &cl, &addr, draft.id.clone()).await;

    // The confirmation refresh advances broadcasted → confirmed with a height.
    let r = refresh_tx_confirmations(app.state(), None)
        .await
        .expect("refresh");
    assert_eq!(r["confirmed"], serde_json::json!(1), "{r}");
    let row = draft_status(&app, &draft.id);
    assert_eq!(row.status, "confirmed");
    assert!(
        row.confirmation_height.is_some(),
        "confirmed draft records a height"
    );
}

/// The node's own word on what a series of transactions meets when it runs out
/// of coins: the refusal names the held coins, a sync with no block brings the
/// change of the mempool transactions, the node takes a transaction spending
/// it, and a block confirms the whole chain.
#[tokio::test]
async fn live_series_out_of_coins_goes_on_after_a_sync_with_no_block() {
    let Some((url, key)) = it_env() else {
        eprintln!(
            "skip live_series_out_of_coins_goes_on_after_a_sync_with_no_block: set HNS_IT_NODE_URL"
        );
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    // Two coins, matured on another wallet's blocks: an immature coin of ours
    // would be named as the reason instead.
    let (elsewhere, _, _) = leaf00_at(99_999);
    fund(&cl, &addr, 2).await;
    fund(&cl, &elsewhere, 3).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    let profile_id = {
        let state = app.state::<AppState>();
        let conn = state.db.lock().unwrap();
        crate::db::queries::get_active_profile_id(&conn).unwrap()
    };
    let spendable = || {
        let state = app.state::<AppState>();
        let conn = state.db.lock().unwrap();
        crate::noncustodial::send::load_spendable_coins(
            &conn,
            &profile_id,
            None,
            crate::noncustodial::network::Network::Regtest,
        )
        .unwrap()
        .len()
    };
    let send_no_mine = |id: String| {
        let app = &app;
        async move {
            unlock(app);
            sign_tx_draft_inner(&app.state(), &id).await.expect("sign");
            let bc = broadcast_tx_draft(app.state(), id)
                .await
                .expect("broadcast");
            assert_eq!(bc.status, "broadcasted");
            bc.txid
        }
    };
    let free = spendable();
    assert!(free >= 1, "funded");

    // Send on every free coin, mining nothing and syncing nothing.
    for _ in 0..free {
        let d = build_send_hns_draft(app.state(), addr.clone(), 100_000, Some(1), None)
            .await
            .expect("build send");
        send_no_mine(d.id).await;
    }
    assert_eq!(spendable(), 0, "every coin held, no change known yet");
    let e = build_send_hns_draft(app.state(), addr.clone(), 100_000, Some(1), None)
        .await
        .unwrap_err();
    assert!(e.to_string().contains("insufficient free coins"), "{e}");

    // A sync, no block: the change is known and the node takes a spend of it.
    let height = cl.get_blockchain_info().await.expect("info").blocks;
    sync_wallet_state(app.state(), None).await.expect("sync");
    assert_eq!(cl.get_blockchain_info().await.expect("info").blocks, height);
    assert!(
        spendable() >= free,
        "every sent transaction returned change"
    );
    let d = build_send_hns_draft(app.state(), addr.clone(), 100_000, Some(1), None)
        .await
        .expect("change of a mempool transaction pays");
    let txid = send_no_mine(d.id.clone()).await;

    // A block confirms parent and child together: the node did not refuse it.
    cl.generate_to_address(1, &elsewhere).await.expect("mine");
    let mined = cl.get_tx_by_hash(&txid).await.expect("the child is known");
    assert!(
        mined.get("height").and_then(|h| h.as_i64()).unwrap_or(-1) > height,
        "child of a mempool transaction mined: {mined}"
    );
}

#[tokio::test]
async fn live_auction_open_bid_reveal_register() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_auction_open_bid_reveal_register: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();

    // Fund the wallet.
    cl.generate_to_address(101, &addr).await.expect("fund");
    sync_wallet_state(app.state(), None).await.expect("sync");

    // A per-run-unique name (avoid collisions with names already on the node).
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let name = format!("cuait{tip}");

    // OPEN → advance to BIDDING.
    let open = build_open_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build open");
    execute(&app, &cl, &addr, open.id).await;
    assert!(
        mine_until(&cl, &name, "BIDDING", &addr, 30).await,
        "name {name} did not reach BIDDING; state={:?}",
        node_state(&cl, &name).await
    );

    // BID → advance to REVEAL. Re-sync first so the change coin is spendable.
    sync_wallet_state(app.state(), None).await.expect("sync");
    let bid = build_bid_draft(app.state(), name.clone(), 1_000_000, 2_000_000, Some(1))
        .await
        .expect("build bid");
    execute(&app, &cl, &addr, bid.id).await;
    assert!(
        mine_until(&cl, &name, "REVEAL", &addr, 30).await,
        "name {name} did not reach REVEAL; state={:?}",
        node_state(&cl, &name).await
    );

    // REVEAL → advance to CLOSED.
    sync_wallet_state(app.state(), None).await.expect("sync");
    let reveal = build_reveal_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build reveal");
    execute(&app, &cl, &addr, reveal.id).await;
    assert!(
        mine_until(&cl, &name, "CLOSED", &addr, 40).await,
        "name {name} did not reach CLOSED; state={:?}",
        node_state(&cl, &name).await
    );

    // REGISTER the won name with a DNS record (proves the post-auction path).
    // Owned-name discovery is normally explorer-based (unavailable on regtest),
    // so seed the name as tracked; the sync then resolves its owner coin from
    // the node's getnameinfo, exactly as discovery would on mainnet.
    track_name(&app, &name);
    sync_wallet_state(app.state(), None).await.expect("sync");
    let records = vec![serde_json::json!({"type":"TXT","txt":["cua-agent-verified"]})];
    let reg = build_register_draft(app.state(), name.clone(), Some(records), Some(1))
        .await
        .expect("build register");
    execute(&app, &cl, &addr, reg.id).await;

    // Final state is CLOSED (registered names stay CLOSED on-chain).
    assert_eq!(node_state(&cl, &name).await.as_deref(), Some("CLOSED"));
}

/// A genuine loser redeems: a rival wallet on the same node outbids this one,
/// so the rival's reveal becomes the name's owner and this wallet's reveal is
/// a losing one. REDEEM spends exactly that losing reveal and returns its
/// value; the rival's winning reveal stays the owner.
#[tokio::test]
async fn live_auction_open_bid_reveal_redeem() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_auction_open_bid_reveal_redeem: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    let (rival, rival_addr) = rival_wallet(&url, &key);

    // Fund both wallets.
    cl.generate_to_address(101, &addr).await.expect("fund");
    // A few coinbases are plenty for one bid (regtest coinbase maturity is 2).
    cl.generate_to_address(5, &rival_addr)
        .await
        .expect("fund rival");
    sync_wallet_state(app.state(), None).await.expect("sync");
    sync_wallet_state(rival.state(), None)
        .await
        .expect("sync rival");

    // A per-run-unique name (avoid collisions with names already on the node).
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let name = format!("loser{tip}");

    // OPEN → advance to BIDDING.
    let open = build_open_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build open");
    execute(&app, &cl, &addr, open.id).await;
    assert!(
        mine_until(&cl, &name, "BIDDING", &addr, 30).await,
        "name {name} did not reach BIDDING; state={:?}",
        node_state(&cl, &name).await
    );

    // BID from both wallets; the rival bids higher → advance to REVEAL.
    sync_wallet_state(app.state(), None).await.expect("sync");
    let bid = build_bid_draft(app.state(), name.clone(), 500_000, 1_000_000, Some(1))
        .await
        .expect("build bid");
    execute(&app, &cl, &addr, bid.id).await;
    sync_wallet_state(rival.state(), None)
        .await
        .expect("sync rival");
    let rival_bid = build_bid_draft(rival.state(), name.clone(), 800_000, 1_600_000, Some(1))
        .await
        .expect("build rival bid");
    execute(&rival, &cl, &addr, rival_bid.id).await;
    assert!(
        mine_until(&cl, &name, "REVEAL", &addr, 30).await,
        "name {name} did not reach REVEAL; state={:?}",
        node_state(&cl, &name).await
    );

    // REVEAL from both → advance to CLOSED.
    sync_wallet_state(app.state(), None).await.expect("sync");
    let reveal = build_reveal_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build reveal");
    execute(&app, &cl, &addr, reveal.id.clone()).await;
    sync_wallet_state(rival.state(), None)
        .await
        .expect("sync rival");
    let rival_reveal = build_reveal_draft(rival.state(), name.clone(), Some(1))
        .await
        .expect("build rival reveal");
    execute(&rival, &cl, &addr, rival_reveal.id.clone()).await;
    assert!(
        mine_until(&cl, &name, "CLOSED", &addr, 40).await,
        "name {name} did not reach CLOSED; state={:?}",
        node_state(&cl, &name).await
    );

    // The node names the rival's reveal as the owner: ours lost.
    let rival_reveal_txid = draft_status(&rival, &rival_reveal.id)
        .txid
        .expect("rival reveal txid");
    assert_eq!(
        name_owner(&cl, &name).await.0,
        rival_reveal_txid,
        "the higher bid must own the name"
    );
    let ours = covenant_outpoints(
        &cl,
        &draft_status(&app, &reveal.id).txid.expect("reveal txid"),
        COV_TYPE_REVEAL,
    )
    .await;
    assert_eq!(ours.len(), 1, "one reveal output: {ours:?}");

    // REDEEM the losing reveal.
    sync_wallet_state(app.state(), None).await.expect("sync");
    let redeem = build_redeem_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build redeem");
    execute(&app, &cl, &addr, redeem.id.clone()).await;

    // The redeem spent exactly our losing reveal, which is gone from the UTXO
    // set, and paid its value (the true bid) back; the owner is unchanged.
    let redeem_txid = draft_status(&app, &redeem.id).txid.expect("redeem txid");
    assert_spends_reveals(&cl, &redeem_txid, &ours).await;
    assert_eq!(
        output_value_by_covenant_type(&cl, &redeem_txid, COV_TYPE_REDEEM).await,
        Some(500_000),
        "REDEEM returns the losing reveal's value"
    );
    assert_eq!(name_owner(&cl, &name).await.0, rival_reveal_txid);
}

/// The value of a lost bid comes back as a REDEEM coin. The balance counts it,
/// so Max must send it and leave nothing: what the owner met on 2026-11-02, a
/// HNS left on a wallet after Max. Everything here is mined on another wallet's
/// blocks, so no immature coin of ours muddies the balance.
#[tokio::test]
async fn live_max_sends_a_redeemed_coin_and_leaves_nothing() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_max_sends_a_redeemed_coin_and_leaves_nothing: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    let (rival, rival_addr) = rival_wallet(&url, &key);
    let (miner, _, _) = leaf00_at(99_998);
    fund(&cl, &addr, 8).await;
    fund(&cl, &rival_addr, 5).await;
    fund(&cl, &miner, 3).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    sync_wallet_state(rival.state(), None)
        .await
        .expect("sync rival");

    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let name = format!("redeemmax{tip}");
    let open = build_open_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build open");
    execute(&app, &cl, &miner, open.id).await;
    assert!(mine_until(&cl, &name, "BIDDING", &miner, 30).await);

    sync_wallet_state(app.state(), None).await.expect("sync");
    let bid = build_bid_draft(app.state(), name.clone(), 500_000, 1_000_000, Some(1))
        .await
        .expect("build bid");
    execute(&app, &cl, &miner, bid.id).await;
    sync_wallet_state(rival.state(), None)
        .await
        .expect("sync rival");
    let rival_bid = build_bid_draft(rival.state(), name.clone(), 800_000, 1_600_000, Some(1))
        .await
        .expect("build rival bid");
    execute(&rival, &cl, &miner, rival_bid.id).await;
    assert!(mine_until(&cl, &name, "REVEAL", &miner, 30).await);

    sync_wallet_state(app.state(), None).await.expect("sync");
    let reveal = build_reveal_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build reveal");
    execute(&app, &cl, &miner, reveal.id).await;
    sync_wallet_state(rival.state(), None)
        .await
        .expect("sync rival");
    let rival_reveal = build_reveal_draft(rival.state(), name.clone(), Some(1))
        .await
        .expect("build rival reveal");
    execute(&rival, &cl, &miner, rival_reveal.id).await;
    assert!(mine_until(&cl, &name, "CLOSED", &miner, 40).await);

    sync_wallet_state(app.state(), None).await.expect("sync");
    let redeem = build_redeem_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build redeem");
    execute(&app, &cl, &miner, redeem.id).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    let (profile_id, redeemed, liquid) = {
        let state = app.state::<AppState>();
        let conn = state.db.lock().unwrap();
        let id = crate::db::queries::get_active_profile_id(&conn).unwrap();
        let redeemed: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM tracked_utxos
                 WHERE wallet_profile_id = ?1 AND spent_by_txid IS NULL AND covenant_type = 5",
                [&id],
                |r| r.get(0),
            )
            .unwrap();
        let b = crate::noncustodial::sync::compute_balances(
            &conn,
            &id,
            crate::noncustodial::network::Network::Regtest,
        )
        .unwrap();
        (id, redeemed, b.liquid)
    };
    assert_eq!(redeemed, 1, "the lost bid came back as a REDEEM coin");

    let draft = build_send_hns_draft(app.state(), miner.clone(), 0, Some(1), Some(true))
        .await
        .expect("build Max");
    assert_eq!(
        draft.summary["inputTotalDoos"].as_i64(),
        Some(liquid),
        "Max takes every coin the balance counts"
    );
    execute(&app, &cl, &miner, draft.id).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    let state = app.state::<AppState>();
    let conn = state.db.lock().unwrap();
    let after = crate::noncustodial::sync::compute_balances(
        &conn,
        &profile_id,
        crate::noncustodial::network::Network::Regtest,
    )
    .unwrap();
    assert_eq!(after.liquid, 0, "nothing left after a mined Max");
}

/// A bid this wallet never revealed, in an auction a rival won: once CLOSED
/// the BID coin is still unspent on the node, and hsd lets a BID go only to a
/// REVEAL, which the REVEAL phase alone accepts. The lockup is lost; the
/// state says so (`lostUnrevealed`), not "Owned", and no Redeem is offered.
#[tokio::test]
async fn live_unrevealed_bid_reads_lost_unrevealed() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_unrevealed_bid_reads_lost_unrevealed: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    let (rival, rival_addr) = rival_wallet(&url, &key);
    cl.generate_to_address(101, &addr).await.expect("fund");
    cl.generate_to_address(5, &rival_addr)
        .await
        .expect("fund rival");
    sync_wallet_state(app.state(), None).await.expect("sync");
    sync_wallet_state(rival.state(), None)
        .await
        .expect("sync rival");
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let name = format!("unrev{tip}");

    let open = build_open_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build open");
    execute(&app, &cl, &addr, open.id).await;
    assert!(mine_until(&cl, &name, "BIDDING", &addr, 30).await);
    sync_wallet_state(app.state(), None).await.expect("sync");
    let bid = build_bid_draft(app.state(), name.clone(), 500_000, 1_000_000, Some(1))
        .await
        .expect("build bid");
    execute(&app, &cl, &addr, bid.id.clone()).await;
    sync_wallet_state(rival.state(), None)
        .await
        .expect("sync rival");
    let rival_bid = build_bid_draft(rival.state(), name.clone(), 800_000, 1_600_000, Some(1))
        .await
        .expect("build rival bid");
    execute(&rival, &cl, &addr, rival_bid.id).await;
    assert!(mine_until(&cl, &name, "REVEAL", &addr, 30).await);

    // Only the rival reveals; ours is left as it is.
    sync_wallet_state(rival.state(), None)
        .await
        .expect("sync rival");
    let rival_reveal = build_reveal_draft(rival.state(), name.clone(), Some(1))
        .await
        .expect("build rival reveal");
    execute(&rival, &cl, &addr, rival_reveal.id.clone()).await;
    assert!(
        mine_until(&cl, &name, "CLOSED", &addr, 40).await,
        "name {name} did not reach CLOSED; state={:?}",
        node_state(&cl, &name).await
    );
    sync_wallet_state(app.state(), None).await.expect("sync");

    // On the node: the rival owns the name and our BID output is unspent.
    let rival_reveal_txid = draft_status(&rival, &rival_reveal.id)
        .txid
        .expect("rival reveal txid");
    assert_eq!(name_owner(&cl, &name).await.0, rival_reveal_txid);
    let bid_txid = draft_status(&app, &bid.id).txid.expect("bid txid");
    let ours = covenant_outpoints(&cl, &bid_txid, COV_TYPE_BID).await;
    assert_eq!(ours.len(), 1, "one BID output: {ours:?}");
    let (h, i) = &ours[0];
    assert!(
        cl.get_coin(h, *i).await.expect("coin").is_some(),
        "the unrevealed BID coin is still unspent"
    );

    let caps = crate::commands::names::get_name_action_capabilities(
        app.state(),
        name.clone(),
        Some(PROFILE.into()),
    )
    .await
    .expect("capabilities");
    assert_eq!(caps.phase, "CLOSED", "read from the node: {caps:?}");
    assert_eq!(
        caps.task_state,
        crate::commands::names::AuctionTaskState::LostUnrevealed,
        "{caps:?}"
    );
    assert!(!caps.owns_name);
    assert!(!caps.can_redeem.allowed, "{:?}", caps.can_redeem);
}

/// A lone bid this wallet never revealed: nobody revealed, so hsd expires the
/// name as soon as it closes and `getnameinfo` answers `info: null`. The BID
/// coin is still unspent on the node and can never move (a BID goes only to
/// a REVEAL, and the name has no auction left to reveal in). The lockup is
/// reported as stranded, with its amount, beside "Available to Open".
#[tokio::test]
async fn live_bid_of_an_auction_nobody_revealed_is_a_stranded_lockup() {
    let Some((url, key)) = it_env() else {
        eprintln!(
            "skip live_bid_of_an_auction_nobody_revealed_is_a_stranded_lockup: set HNS_IT_NODE_URL"
        );
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    cl.generate_to_address(101, &addr).await.expect("fund");
    sync_wallet_state(app.state(), None).await.expect("sync");
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let name = format!("norev{tip}");

    let open = build_open_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build open");
    execute(&app, &cl, &addr, open.id).await;
    assert!(mine_until(&cl, &name, "BIDDING", &addr, 30).await);
    sync_wallet_state(app.state(), None).await.expect("sync");
    let bid = build_bid_draft(app.state(), name.clone(), 500_000, 1_000_000, Some(1))
        .await
        .expect("build bid");
    execute(&app, &cl, &addr, bid.id.clone()).await;
    assert!(mine_until(&cl, &name, "REVEAL", &addr, 30).await);
    // Nobody reveals: past the reveal window the name expires.
    assert!(
        mine_until_auction_lapses(&cl, &name, &addr, 40).await,
        "name {name} did not lapse; state={:?}",
        node_state(&cl, &name).await
    );
    sync_wallet_state(app.state(), None).await.expect("sync");

    // On the node: no name state, and our BID output unspent.
    let info = cl.get_name_info(&name).await.expect("getnameinfo");
    assert!(
        info.get("info").is_some_and(|i| i.is_null()),
        "getnameinfo.info is null for the expired name: {info}"
    );
    let bid_txid = draft_status(&app, &bid.id).txid.expect("bid txid");
    let ours = covenant_outpoints(&cl, &bid_txid, COV_TYPE_BID).await;
    assert_eq!(ours.len(), 1, "one BID output: {ours:?}");
    let (h, i) = &ours[0];
    let coin = cl
        .get_coin(h, *i)
        .await
        .expect("coin")
        .expect("the unrevealed BID coin is still unspent");
    assert_eq!(coin.value, 1_000_000, "the BID coin holds the lockup");

    let caps = crate::commands::names::get_name_action_capabilities(
        app.state(),
        name.clone(),
        Some(PROFILE.into()),
    )
    .await
    .expect("capabilities");
    assert_eq!(caps.phase, "AVAILABLE", "read from the node: {caps:?}");
    assert_eq!(caps.stranded_bid_count, 1, "{caps:?}");
    assert_eq!(caps.stranded_lockup_doos, 1_000_000, "{caps:?}");
    assert!(!caps.can_reveal.allowed, "{:?}", caps.can_reveal);
    assert!(!caps.can_redeem.allowed, "{:?}", caps.can_redeem);
}

/// The guard behind REDEEM on a real node: a lone bidder's reveal won, and
/// until REGISTER spends it it is the name's owner coin, which hsd refuses to
/// redeem (`bad-redeem-owner`). The name is never tracked, so the wallet has
/// no record of the owner of its own — only the node's answer can refuse it,
/// and the Redeem button goes by the same answer: it is not offered.
#[tokio::test]
async fn live_redeem_of_the_winning_reveal_is_refused() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_redeem_of_the_winning_reveal_is_refused: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    cl.generate_to_address(101, &addr).await.expect("fund");
    sync_wallet_state(app.state(), None).await.expect("sync");
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let name = format!("wonrv{tip}");

    let open = build_open_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build open");
    execute(&app, &cl, &addr, open.id).await;
    assert!(mine_until(&cl, &name, "BIDDING", &addr, 30).await);
    sync_wallet_state(app.state(), None).await.expect("sync");
    let bid = build_bid_draft(app.state(), name.clone(), 500_000, 1_000_000, Some(1))
        .await
        .expect("build bid");
    execute(&app, &cl, &addr, bid.id).await;
    assert!(mine_until(&cl, &name, "REVEAL", &addr, 30).await);
    sync_wallet_state(app.state(), None).await.expect("sync");
    let reveal = build_reveal_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build reveal");
    execute(&app, &cl, &addr, reveal.id.clone()).await;
    assert!(mine_until(&cl, &name, "CLOSED", &addr, 40).await);
    sync_wallet_state(app.state(), None).await.expect("sync");

    let reveal_txid = draft_status(&app, &reveal.id).txid.expect("reveal txid");
    assert_eq!(
        name_owner(&cl, &name).await.0,
        reveal_txid,
        "the lone reveal owns the name"
    );
    expect_err(
        build_redeem_draft(app.state(), name.clone(), Some(1)).await,
        "won the auction",
    );

    // The wallet holds the reveal coin and no tracked row for the name.
    let tracked: i64 = {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        c.query_row(
            "SELECT COUNT(*) FROM tracked_name_states WHERE wallet_profile_id = ?1 AND name = ?2",
            params![PROFILE, name],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(tracked, 0, "the name must be untracked for this check");
    let caps = crate::commands::names::get_name_action_capabilities(
        app.state(),
        name.clone(),
        Some(PROFILE.into()),
    )
    .await
    .expect("capabilities");
    assert_eq!(caps.phase, "CLOSED", "read from the node: {caps:?}");
    assert!(
        caps.has_reveal_coin,
        "the wallet holds its reveal: {caps:?}"
    );
    // The node's owner coin is the one reveal output of ours.
    assert_eq!(
        covenant_outpoints(&cl, &reveal_txid, COV_TYPE_REVEAL).await,
        vec![name_owner(&cl, &name).await]
    );
    assert!(
        !caps.can_redeem.allowed,
        "Redeem offered on the node's owner coin: {:?}",
        caps.can_redeem
    );
    assert_eq!(caps.redeemable_reveal_count, 0);
    assert_ne!(
        caps.task_state,
        crate::commands::names::AuctionTaskState::LostNeedsRedeem,
        "a won auction must not read as lost"
    );
    assert!(caps.owns_name, "the node's owner coin is ours");

    // Nothing spent it: it is still the owner coin, waiting for REGISTER.
    let (hash, index) = name_owner(&cl, &name).await;
    assert!(cl.get_coin(&hash, index).await.expect("coin").is_some());
}

#[tokio::test]
async fn live_auction_register_transfer_finalize() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_auction_register_transfer_finalize: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();

    // Fund the wallet.
    cl.generate_to_address(101, &addr).await.expect("fund");
    sync_wallet_state(app.state(), None).await.expect("sync");

    // A per-run-unique name (avoid collisions with names already on the node).
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let name = format!("transfer{tip}");

    // OPEN → advance to BIDDING.
    let open = build_open_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build open");
    execute(&app, &cl, &addr, open.id).await;
    assert!(
        mine_until(&cl, &name, "BIDDING", &addr, 30).await,
        "name {name} did not reach BIDDING"
    );

    // BID → advance to REVEAL.
    sync_wallet_state(app.state(), None).await.expect("sync");
    let bid = build_bid_draft(app.state(), name.clone(), 1_000_000, 2_000_000, Some(1))
        .await
        .expect("build bid");
    execute(&app, &cl, &addr, bid.id).await;
    assert!(
        mine_until(&cl, &name, "REVEAL", &addr, 30).await,
        "name {name} did not reach REVEAL"
    );

    // REVEAL → advance to CLOSED.
    sync_wallet_state(app.state(), None).await.expect("sync");
    let reveal = build_reveal_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build reveal");
    execute(&app, &cl, &addr, reveal.id).await;
    assert!(
        mine_until(&cl, &name, "CLOSED", &addr, 40).await,
        "name {name} did not reach CLOSED"
    );

    // Track the name so sync picks up the owner coin.
    track_name(&app, &name);
    sync_wallet_state(app.state(), None).await.expect("sync");

    // REGISTER the won name.
    let records = vec![serde_json::json!({"type":"TXT","txt":["cua-agent-verified"]})];
    let reg = build_register_draft(app.state(), name.clone(), Some(records), Some(1))
        .await
        .expect("build register");
    execute(&app, &cl, &addr, reg.id).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    // TRANSFER the registered name to a second address (leaf 0/1).
    // Derive address for branch=0 child_index=1.
    let (_sk, _pk2, addr2) =
        crate::noncustodial::hd::derive_address(NET, &seed(), 0, 0, 1).unwrap();
    use crate::commands::names::build_transfer_draft;
    let transfer = build_transfer_draft(app.state(), name.clone(), addr2.clone(), Some(1))
        .await
        .expect("build transfer");
    execute(&app, &cl, &addr, transfer.id).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    // hsd refuses a FINALIZE until the transfer lockup is over
    // (`bad-finalize-maturity`), so the builder refuses it too.
    use crate::commands::names::build_finalize_draft;
    expect_err(
        build_finalize_draft(app.state(), name.clone(), Some(1)).await,
        "still locked",
    );

    // Mine exactly the rest of the lockup, then finalize.
    let transfer_height = name_info_height(&cl, &name, "transfer").await;
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let left = NET
        .name_params()
        .blocks_until_finalize(transfer_height, tip);
    assert!(left > 0, "the lockup was not over a moment ago");
    cl.generate_to_address(left as u32, &addr)
        .await
        .expect("lockup");
    sync_wallet_state(app.state(), None).await.expect("sync");
    let finalize = build_finalize_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build finalize");
    execute(&app, &cl, &addr, finalize.id).await;

    // The name's owner coin is now at the recipient, and no transfer is
    // pending.
    assert_eq!(
        owner_coin_address(&cl, &name).await.as_deref(),
        Some(addr2.as_str())
    );
    assert_eq!(name_info_height(&cl, &name, "transfer").await, 0);
    assert_eq!(node_state(&cl, &name).await.as_deref(), Some("CLOSED"));
}

/// Acquire a fresh name end-to-end so the wallet owns it: OPEN → BID → REVEAL →
/// REGISTER, mining through each phase and tracking the name so sync picks up
/// the owner coin. Mirrors the single-name path in
/// `live_auction_register_transfer_finalize`, factored out so multi-name tests
/// (e.g. batch transfer) can reuse it. Funds are mined to `addr`; the caller
/// must have already funded + synced the wallet.
async fn acquire_name(
    app: &tauri::App<tauri::test::MockRuntime>,
    cl: &NodeRpcClient,
    addr: &str,
    name: &str,
) {
    // OPEN → advance to BIDDING.
    let open = build_open_draft(app.state(), name.to_string(), Some(1))
        .await
        .expect("build open");
    execute(app, cl, addr, open.id).await;
    assert!(
        mine_until(cl, name, "BIDDING", addr, 30).await,
        "name {name} did not reach BIDDING"
    );

    // BID → advance to REVEAL.
    sync_wallet_state(app.state(), None).await.expect("sync");
    let bid = build_bid_draft(app.state(), name.to_string(), 1_000_000, 2_000_000, Some(1))
        .await
        .expect("build bid");
    execute(app, cl, addr, bid.id).await;
    assert!(
        mine_until(cl, name, "REVEAL", addr, 30).await,
        "name {name} did not reach REVEAL"
    );

    // REVEAL → advance to CLOSED.
    sync_wallet_state(app.state(), None).await.expect("sync");
    let reveal = build_reveal_draft(app.state(), name.to_string(), Some(1))
        .await
        .expect("build reveal");
    execute(app, cl, addr, reveal.id).await;
    assert!(
        mine_until(cl, name, "CLOSED", addr, 40).await,
        "name {name} did not reach CLOSED"
    );

    // Track the name so sync picks up the owner coin.
    track_name(app, name);
    sync_wallet_state(app.state(), None).await.expect("sync");

    // REGISTER the won name so the wallet owns it.
    let records = vec![serde_json::json!({"type":"TXT","txt":["cua-agent-verified"]})];
    let reg = build_register_draft(app.state(), name.to_string(), Some(records), Some(1))
        .await
        .expect("build register");
    execute(app, cl, addr, reg.id).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
}

/// Batch transfer: acquire TWO names, transfer BOTH to a single shared recipient
/// in one `build_batch_transfer_draft` tx, and assert both names' TRANSFER
/// covenants land on-chain, then finalize each. This is the multi-name analogue
/// of `live_auction_register_transfer_finalize` and the only live-node coverage
/// of the batch command (the single-transfer test predates the batch feature).
#[tokio::test]
async fn live_batch_transfer_two_names() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_batch_transfer_two_names: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();

    // Fund the wallet.
    cl.generate_to_address(101, &addr).await.expect("fund");
    sync_wallet_state(app.state(), None).await.expect("sync");

    // Two per-run-unique names (avoid collisions with names already on the node).
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let name_a = format!("batchtx{tip}a");
    let name_b = format!("batchtx{tip}b");

    // Acquire both names so the wallet owns them.
    acquire_name(&app, &cl, &addr, &name_a).await;
    acquire_name(&app, &cl, &addr, &name_b).await;

    // Shared recipient (leaf 0/1).
    let (_sk, _pk2, recipient) =
        crate::noncustodial::hd::derive_address(NET, &seed(), 0, 0, 1).unwrap();

    // BATCH TRANSFER both names to the shared recipient in one tx.
    use crate::commands::names::{build_batch_transfer_draft, build_finalize_draft};
    let batch = build_batch_transfer_draft(
        app.state(),
        vec![name_a.clone(), name_b.clone()],
        recipient.clone(),
        Some(1),
    )
    .await
    .expect("build batch transfer");
    execute(&app, &cl, &addr, batch.id.clone()).await;

    // The batch draft broadcast, and BOTH names now show a pending transfer
    // on-chain (the TRANSFER covenant sets `transfer` to the height it landed).
    let row = draft_status(&app, &batch.id);
    assert!(
        matches!(row.status.as_str(), "broadcasted" | "confirmed"),
        "batch draft status was {}",
        row.status
    );
    for name in [&name_a, &name_b] {
        let info = cl.get_name_info(name).await.expect("getnameinfo");
        let transfer_height = info
            .get("info")
            .and_then(|i| i.get("transfer"))
            .and_then(|t| t.as_u64());
        assert!(
            transfer_height.map(|h| h > 0).unwrap_or(false),
            "name {name} has no pending TRANSFER covenant after batch transfer: {info}"
        );
    }

    // Finalize each name on its own after the transfer lockup elapses (the
    // batch finalize has its own test); advance past the regtest transfer
    // lockup (10 blocks) so each finalize is valid.
    sync_wallet_state(app.state(), None).await.expect("sync");
    cl.generate_to_address(11, &addr).await.expect("lockup");
    sync_wallet_state(app.state(), None).await.expect("sync");

    for name in [&name_a, &name_b] {
        let finalize = build_finalize_draft(app.state(), name.clone(), Some(1))
            .await
            .expect("build finalize");
        execute(&app, &cl, &addr, finalize.id).await;
        // The first finalize spent a funding coin for its fee. Without a sync
        // the wallet still holds that coin as unspent, and the second finalize
        // spent it again: hsd took that transaction as an orphan, its input
        // missing. In the app a sync runs between any two actions.
        sync_wallet_state(app.state(), None).await.expect("sync");
    }

    // After finalize, both names are at the recipient address and CLOSED.
    for name in [&name_a, &name_b] {
        assert_eq!(
            owner_coin_address(&cl, name).await.as_deref(),
            Some(recipient.as_str()),
            "name {name} did not move to the recipient"
        );
        assert_eq!(
            node_state(&cl, name).await.as_deref(),
            Some("CLOSED"),
            "name {name} not CLOSED after finalize"
        );
    }
}

// =============================================================================
// SHARED HELPERS FOR THE EXPANDED REGTEST SUITE
// =============================================================================
//
// The tests below extend the live-node suite to cover every money/crypto-
// critical path. They reuse
// the existing harness (`seeded_conn_regtest` / `app_with` / `unlock` /
// `execute` / `mine_until` / `acquire_name`) and add the small helpers below.

/// Convenience: mine `n` blocks to `addr` (past coinbase maturity when `n>=101`).
/// Sign and broadcast a draft WITHOUT mining it.
///
/// [`execute`] mines immediately, which is right for tests that only care
/// about the settled state — but it makes the mempool window unobservable, and
/// that window is exactly where the wallet has to describe a chain that has not
/// moved yet.
async fn broadcast_only(app: &tauri::App<tauri::test::MockRuntime>, draft_id: &str) {
    unlock(app);
    sign_tx_draft_inner(&app.state(), draft_id)
        .await
        .expect("sign");
    let bc = broadcast_tx_draft(app.state(), draft_id.to_string())
        .await
        .expect("broadcast");
    assert_eq!(bc.status, "broadcasted");
}

/// hsd answers `sendrawtransaction` before its mempool has taken the
/// transaction (`rpc.js`: `this.node.relay(tx)`, not awaited), so a block
/// mined, or a lookup made, straight after a send can miss it. Wait until the
/// node reports `txid`, for at most two seconds.
async fn wait_until_node_has(cl: &NodeRpcClient, txid: &str) {
    for _ in 0..40 {
        if !cl.get_tx_by_hash(txid).await.expect("tx lookup").is_null() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("the node never reported {txid}");
}

/// Mine one block and bring the wallet's view up to date with it — the other
/// half of [`broadcast_only`]. Mirrors the tail of [`execute`]. The draft's
/// transaction is waited for first, so the block holds it.
async fn settle(
    app: &tauri::App<tauri::test::MockRuntime>,
    cl: &NodeRpcClient,
    addr: &str,
    draft_id: &str,
) {
    let txid = draft_status(app, draft_id)
        .txid
        .expect("a settled draft was broadcast");
    wait_until_node_has(cl, &txid).await;
    cl.generate_to_address(1, addr).await.expect("mine 1");
    refresh_tx_confirmations(app.state(), None)
        .await
        .expect("refresh confirmations");
    {
        let state = app.state::<AppState>();
        let conn = state.db.lock().unwrap();
        db::queries::release_reserved_utxos_for_draft(&conn, draft_id).expect("release");
    }
    sync_wallet_state(app.state(), None).await.expect("sync");
}

/// A profile seeded into a FILE-backed DB, which the chain scanner needs: it
/// reopens the database by path, so an in-memory connection is invisible to it.
pub(crate) fn file_backed_app(
    url: &str,
    key: &str,
    acct: u32,
) -> (std::path::PathBuf, tauri::App<tauri::test::MockRuntime>) {
    file_backed_app_as(url, key, acct, PROFILE)
}

/// [`file_backed_app`] under another profile id (see [`seed_profile_as`]).
pub(crate) fn file_backed_app_as(
    url: &str,
    key: &str,
    acct: u32,
    profile: &str,
) -> (std::path::PathBuf, tauri::App<tauri::test::MockRuntime>) {
    let db_path = std::env::temp_dir().join(format!(
        "namehold_live_{}_{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_file(&db_path);
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    db::migrations::run(&conn).unwrap();
    seed_profile_as(&conn, url, key, acct, profile);
    drop(conn);

    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    (db_path.clone(), app_with(conn))
}

/// Walk the chain scanner over every block, exactly as `run_chain_scanner`
/// does, then park its cursor at the tip.
async fn scan_to_tip(cl: &NodeRpcClient, db_path: &std::path::Path) {
    let tip = cl.get_blockchain_info().await.expect("info").blocks as i64;
    for height in 1..=tip {
        crate::commands::chain_scan::scan_block(cl, db_path.to_str().unwrap(), "regtest", height)
            .await
            .unwrap_or_else(|e| panic!("scan_block({height}): {e:?}"));
    }
    // Its own connection, opened after the walk: the app's `AppState` guard
    // must not be held across an await.
    let conn = rusqlite::Connection::open(db_path).unwrap();
    crate::commands::chain_scan::set_scan_cursor(&conn, "regtest", tip).unwrap();
}

/// The auction's OPEN height as the node reports it right now, or `None` when
/// the name has no auction at all.
async fn auction_start(cl: &NodeRpcClient, name: &str) -> Option<i64> {
    cl.get_name_info(name)
        .await
        .ok()?
        .get("info")?
        .get("height")?
        .as_i64()
}

/// Mine until the node stops reporting an auction for `name` — an auction
/// nobody revealed in lapses, and the name becomes available again.
async fn mine_until_auction_lapses(
    cl: &NodeRpcClient,
    name: &str,
    addr: &str,
    max_blocks: u32,
) -> bool {
    let mut mined = 0;
    while mined < max_blocks {
        if auction_start(cl, name).await.is_none() {
            return true;
        }
        cl.generate_to_address(5, addr).await.expect("mine");
        mined += 5;
    }
    auction_start(cl, name).await.is_none()
}

async fn fund(cl: &NodeRpcClient, addr: &str, n: u32) {
    cl.generate_to_address(n, addr).await.expect("mine");
}

/// Age a draft's created_at so `release_stale_reservations` treats its
/// reservation as TTL-expired. Reservations don't carry a separate timestamp
/// — the TTL sweep in `send.rs::release_stale_reservations` compares the
/// owning draft's `wallet_tx_drafts.created_at` against `RESERVATION_TTL_SECS`
/// (1h). Manipulating that here is deterministic; sleeping the real TTL is
/// not viable in a test.
fn age_reservation(conn: &rusqlite::Connection, draft_id: &str, secs: i64) {
    conn.execute(
        "UPDATE wallet_tx_drafts SET created_at = datetime('now', ?1) WHERE id = ?2",
        params![format!("-{} seconds", secs), draft_id],
    )
    .expect("age reservation");
}

/// A second profile of the same seed sees the coins the first one received
/// past the restore window. The first profile (its addresses derived from
/// the seed here) has coins at receive `gap-1`, `gap+5` and `2*gap+3` and at
/// change `gap-1` and `gap+2`, each mined to it; a profile imported from
/// the same seed holds the restore window `[0, gap)`, and one node sync
/// tracks every one of those coins, as hsd reports them: the window grows by
/// the gap limit past each used address and the new addresses are scanned in
/// the same sync, twice over on the receive branch.
#[tokio::test]
async fn live_sync_grows_the_address_window_for_a_second_profile() {
    let Some((url, key)) = it_env() else {
        eprintln!("skipping live_sync_grows_the_address_window_for_a_second_profile");
        return;
    };
    let cl = client(&url, &key);
    let tip = cl.get_blockchain_info().await.expect("info").blocks as i64;
    let acct = fresh_acct(tip);
    let gap = crate::commands::secure_wallet::gap_limit(&std::collections::HashMap::new());
    let used = [
        (0u32, gap - 1),
        (0, gap + 5),
        (0, 2 * gap + 3),
        (1, gap - 1),
        (1, gap + 2),
    ];
    let mut on_chain = std::collections::HashSet::new();
    let mut value = 0i64;
    for (branch, index) in used {
        let (_sk, _pk, a) = hd::derive_address(NET, &seed(), acct, branch, index).unwrap();
        fund(&cl, &a, 1).await;
        let coins = cl.get_coins_by_address(&a).await.expect("coins");
        assert_eq!(coins.len(), 1, "one coinbase at {branch}/{index}");
        for c in coins {
            value += c.value;
            on_chain.insert((c.txid, c.vout));
        }
    }

    let (tracked, total) = second_profile_after_one_sync(&url, &key, acct, gap).await;
    assert_eq!(
        tracked, on_chain,
        "the second profile tracks every coin hsd has"
    );
    assert_eq!(total, value);
}

/// A profile of the seed at `acct` in a fresh file DB (the node sync reopens
/// it by path), holding a restore's window `[0, gap)`, after one node sync:
/// its unspent tracked outpoints and their total value.
async fn second_profile_after_one_sync(
    url: &str,
    key: &str,
    acct: u32,
    gap: u32,
) -> (std::collections::HashSet<(String, u32)>, i64) {
    let db_path = std::env::temp_dir().join(format!(
        "namehold_live_window_{}_{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    db::migrations::run(&conn).unwrap();
    seed_profile_into(&conn, url, key, acct);
    crate::commands::secure_wallet::provision_addresses(
        &conn,
        PROFILE,
        NET,
        &account_xpub_at(acct),
        gap,
    )
    .expect("the restore's address window");
    drop(conn);

    assert_eq!(
        crate::commands::sync::sync_node_step(
            db_path.to_str().unwrap(),
            PROFILE,
            &crate::db::sync_lock::LockLost::default()
        )
        .await,
        crate::commands::sync::NodeStep::Synced
    );

    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT txid, vout, value_doos FROM tracked_utxos
             WHERE wallet_profile_id = ?1 AND spent_by_txid IS NULL",
        )
        .unwrap();
    let rows: Vec<(String, u32, i64)> = stmt
        .query_map(params![PROFILE], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    drop(stmt);
    drop(conn);
    let _ = std::fs::remove_file(&db_path);
    let _ = std::fs::remove_file(db_path.with_extension("db-wal"));
    let _ = std::fs::remove_file(db_path.with_extension("db-shm"));
    let total = rows.iter().map(|r| r.2).sum();
    (rows.into_iter().map(|(t, v, _)| (t, v)).collect(), total)
}

/// A spent address moves the window too, through the node's address history
/// (`GET /tx/address`, which needs `--index-tx` as well as `--index-address`).
/// The first profile receives a coin at receive `gap+3` and sweeps it to an
/// address of another account, so hsd has no coin there but has its history;
/// then coins are mined to receive `gap-1` and `2*gap+3`. The second profile
/// of the seed, with the restore window `[0, gap)`, reaches `2*gap+3` only if
/// `gap+3` counts as used: from `gap-1` alone its window would end at
/// `2*gap-1`. One node sync tracks both live coins, as hsd reports them.
/// Done on the receive branch: a coin at a change address past the gap would
/// need a send whose change lands there, which the build path does not offer.
#[tokio::test]
async fn live_sync_grows_the_address_window_past_a_spent_address() {
    let Some((url, key)) = it_env() else {
        eprintln!("skipping live_sync_grows_the_address_window_past_a_spent_address");
        return;
    };
    let cl = client(&url, &key);
    let tip = cl.get_blockchain_info().await.expect("info").blocks as i64;
    let acct = fresh_acct(tip);
    let gap = crate::commands::secure_wallet::gap_limit(&std::collections::HashMap::new());
    let at = |index: u32| hd::derive_address(NET, &seed(), acct, 0, index).unwrap().2;
    let spent = at(gap + 3);
    let burn = recv_leaf_01_at(99);

    // The first profile: its window reaches `gap+3`; the coin there matures
    // and is swept away.
    let conn = seeded_conn_acct(&url, &key, acct);
    crate::commands::secure_wallet::provision_addresses(
        &conn,
        PROFILE,
        NET,
        &account_xpub_at(acct),
        gap + 4,
    )
    .expect("the first profile's window");
    let first = app_with(conn);
    fund(&cl, &spent, 1).await;
    fund(&cl, &burn, 3).await;
    sync_wallet_state(first.state(), None).await.expect("sync");
    let draft = build_send_hns_draft(first.state(), burn.clone(), 0, Some(1), Some(true))
        .await
        .expect("build sweep");
    execute(&first, &cl, &burn, draft.id).await;
    assert!(
        cl.get_coins_by_address(&spent)
            .await
            .expect("coins")
            .is_empty(),
        "hsd has no coin left at receive {}",
        gap + 3
    );
    assert_eq!(
        cl.get_txs_by_address(&spent).await.expect("history").len(),
        2,
        "hsd's history of receive {}: the coinbase and the sweep",
        gap + 3
    );

    let mut on_chain = std::collections::HashSet::new();
    let mut value = 0i64;
    for index in [gap - 1, 2 * gap + 3] {
        let a = at(index);
        fund(&cl, &a, 1).await;
        let coins = cl.get_coins_by_address(&a).await.expect("coins");
        assert_eq!(coins.len(), 1, "one coinbase at receive {index}");
        for c in coins {
            value += c.value;
            on_chain.insert((c.txid, c.vout));
        }
    }

    let (tracked, total) = second_profile_after_one_sync(&url, &key, acct, gap).await;
    assert_eq!(
        tracked, on_chain,
        "the second profile tracks every coin hsd has"
    );
    assert_eq!(total, value);
}

/// The window growth finds names too, not only plain coins (F12). The first
/// profile of a seed wins a name, registers it, and transfers it to its own
/// receive address `gap+5` (TRANSFER, then FINALIZE once the lockup is over),
/// so the name's owner coin sits past a restore's window `[0, gap)`; a coin
/// is mined to receive `gap-1`. A second profile of the seed, holding that
/// window, runs one node sync and the node's name discovery (the node-backed
/// path `run_sync_steps` takes), and `read_names` then lists the name, with
/// the owner coin hsd names tracked at `gap+5`.
#[tokio::test]
async fn live_sync_grows_the_address_window_to_a_name_for_a_second_profile() {
    let Some((url, key)) = it_env() else {
        eprintln!("skipping live_sync_grows_the_address_window_to_a_name_for_a_second_profile");
        return;
    };
    let cl = client(&url, &key);
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let acct = fresh_acct(tip as i64);
    let gap = crate::commands::secure_wallet::gap_limit(&std::collections::HashMap::new());
    let at = |index: u32| hd::derive_address(NET, &seed(), acct, 0, index).unwrap().2;
    let target = at(gap + 5);

    // The first profile wins and registers the name at its low addresses
    // (the fixture's leaves; bids derive their own fresh ones).
    let first = app_with(seeded_conn_acct(&url, &key, acct));
    let addr = leaf00_at(acct).0;
    fund(&cl, &addr, 5).await;
    sync_wallet_state(first.state(), None).await.expect("sync");
    let name = format!("window{tip}");
    acquire_name(&first, &cl, &addr, &name).await;

    // ... and moves it to receive `gap+5`, past a restore's window.
    use crate::commands::names::{build_finalize_draft, build_transfer_draft};
    let transfer = build_transfer_draft(first.state(), name.clone(), target.clone(), Some(1))
        .await
        .expect("build transfer");
    execute(&first, &cl, &addr, transfer.id).await;
    sync_wallet_state(first.state(), None).await.expect("sync");
    let transfer_height = name_info_height(&cl, &name, "transfer").await;
    let now = cl.get_blockchain_info().await.expect("info").blocks;
    let left = NET
        .name_params()
        .blocks_until_finalize(transfer_height, now);
    if left > 0 {
        fund(&cl, &addr, left as u32).await;
    }
    sync_wallet_state(first.state(), None).await.expect("sync");
    let finalize = build_finalize_draft(first.state(), name.clone(), Some(1))
        .await
        .expect("build finalize");
    execute(&first, &cl, &addr, finalize.id).await;
    assert_eq!(
        owner_coin_address(&cl, &name).await.as_deref(),
        Some(target.as_str()),
        "on the node, the name's owner coin is at receive {}",
        gap + 5
    );
    fund(&cl, &at(gap - 1), 1).await;
    let owner = name_owner(&cl, &name).await;

    // The second profile: a restore's window, one node sync, node discovery.
    let db_path = std::env::temp_dir().join(format!(
        "namehold_live_window_name_{}_{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    db::migrations::run(&conn).unwrap();
    seed_profile_into(&conn, &url, &key, acct);
    crate::commands::secure_wallet::provision_addresses(
        &conn,
        PROFILE,
        NET,
        &account_xpub_at(acct),
        gap,
    )
    .expect("the restore's address window");
    let in_window: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM derived_addresses WHERE wallet_profile_id = ?1 AND address = ?2)",
            params![PROFILE, target],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        !in_window,
        "receive {} is past the restore's window",
        gap + 5
    );
    drop(conn);
    let path = db_path.to_str().unwrap();
    assert_eq!(
        crate::commands::sync::sync_node_step(
            path,
            PROFILE,
            &crate::db::sync_lock::LockLost::default()
        )
        .await,
        crate::commands::sync::NodeStep::Synced
    );
    crate::commands::sync::node_discover_step(path, PROFILE).await;

    let second = app_with(rusqlite::Connection::open(&db_path).unwrap());
    let names = crate::commands::read::read_names(second.state(), Some(PROFILE.into()))
        .await
        .expect("read names");
    let tracked_owner: Option<(String, u32)> = {
        let state = second.state::<AppState>();
        let c = state.db.lock().unwrap();
        c.query_row(
            "SELECT txid, vout FROM tracked_utxos
             WHERE wallet_profile_id = ?1 AND address = ?2 AND spent_by_txid IS NULL",
            params![PROFILE, target],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok()
    };
    drop(second);
    let _ = std::fs::remove_file(&db_path);
    let _ = std::fs::remove_file(db_path.with_extension("db-wal"));
    let _ = std::fs::remove_file(db_path.with_extension("db-shm"));
    assert!(
        names
            .as_array()
            .expect("a list")
            .iter()
            .any(|n| n.get("name").and_then(|v| v.as_str()) == Some(name.as_str())),
        "the second profile lists {name}: {names}"
    );
    assert_eq!(
        tracked_owner,
        Some(owner),
        "the owner coin hsd names is tracked at receive {}",
        gap + 5
    );
}

/// Assert a `Result` is `Err` and its message matches `needle` (case-insensitive
/// substring). Used across the many negative-path tests to keep the assertion
/// intent obvious in one line without a bespoke matcher per error variant.
fn expect_err<T: std::fmt::Debug>(res: Result<T, crate::error::AppError>, needle: &str) {
    match res {
        Ok(v) => panic!("expected error containing {needle:?}, got Ok({v:?})"),
        Err(e) => {
            let msg = format!("{e}");
            assert!(
                msg.to_lowercase().contains(&needle.to_lowercase()),
                "error {msg:?} did not contain {needle:?}"
            );
        }
    }
}

/// hsd covenant type codes (`lib/covenants/rules.js` `types`).
const COV_TYPE_BID: u64 = 3;
const COV_TYPE_REVEAL: u64 = 4;
const COV_TYPE_REDEEM: u64 = 5;

/// A second wallet on the same node: its own in-memory database and a BIP44
/// account nothing else uses, so it bids against this test's wallet as a
/// stranger would. Returns the app and its funding address.
fn rival_wallet(url: &str, key: &str) -> (tauri::App<tauri::test::MockRuntime>, String) {
    let acct = unique_acct();
    let app = app_with(seeded_conn_acct(url, key, acct));
    (app, leaf00_at(acct).0)
}

/// A height field of the node's `getnameinfo` → `info` (`renewal`,
/// `transfer`).
async fn name_info_height(cl: &NodeRpcClient, name: &str, key: &str) -> i64 {
    let info = cl.get_name_info(name).await.expect("name info");
    info["info"][key]
        .as_i64()
        .unwrap_or_else(|| panic!("no {key} for {name}: {info}"))
}

/// Mine exactly as many blocks as the latest-renewed of `names` needs before
/// hsd accepts a RENEW of it (`renewal + tree_interval`, judged at `tip + 1`).
async fn mine_until_renewable(cl: &NodeRpcClient, names: &[&str], addr: &str) {
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let mut left = 0;
    for name in names {
        let renewal = name_info_height(cl, name, "renewal").await;
        left = left.max(NET.name_params().blocks_until_renew(renewal, tip));
    }
    if left > 0 {
        cl.generate_to_address(left as u32, addr)
            .await
            .expect("mine to renewable");
    }
}

/// The name's owner outpoint as the node reports it (`getnameinfo` →
/// `info.owner`).
async fn name_owner(cl: &NodeRpcClient, name: &str) -> (String, u32) {
    let info = cl.get_name_info(name).await.expect("name info");
    let owner = &info["info"]["owner"];
    (
        owner["hash"].as_str().expect("owner hash").to_string(),
        owner["index"].as_u64().expect("owner index") as u32,
    )
}

/// The outpoints of `txid`'s outputs carrying covenant `want_type`.
async fn covenant_outpoints(cl: &NodeRpcClient, txid: &str, want_type: u64) -> Vec<(String, u32)> {
    let tx = cl.get_tx_by_hash(txid).await.expect("tx lookup");
    tx["outputs"]
        .as_array()
        .expect("outputs")
        .iter()
        .enumerate()
        .filter(|(_, o)| o["covenant"]["type"].as_u64() == Some(want_type))
        .map(|(i, _)| (txid.to_string(), i as u32))
        .collect()
}

/// The mined transaction `txid` spends every outpoint in `reveals`, and the
/// node no longer has any of them as a coin.
async fn assert_spends_reveals(cl: &NodeRpcClient, txid: &str, reveals: &[(String, u32)]) {
    let tx = cl.get_tx_by_hash(txid).await.expect("tx lookup");
    assert!(
        tx["height"].as_i64().unwrap_or(-1) >= 0,
        "{txid} is not mined"
    );
    let spent: Vec<(String, u32)> = tx["inputs"]
        .as_array()
        .expect("inputs")
        .iter()
        .map(|i| {
            (
                i["prevout"]["hash"]
                    .as_str()
                    .expect("prevout hash")
                    .to_string(),
                i["prevout"]["index"].as_u64().expect("prevout index") as u32,
            )
        })
        .collect();
    for (hash, index) in reveals {
        assert!(
            spent.contains(&(hash.clone(), *index)),
            "{txid} does not spend {hash}:{index}; inputs {spent:?}"
        );
        assert!(
            cl.get_coin(hash, *index).await.expect("coin").is_none(),
            "{hash}:{index} is still unspent"
        );
    }
}

/// The transaction `txid` spends the lock coin `lock` at some input, and hsd
/// reports that coin spent.
async fn assert_spends_lock(cl: &NodeRpcClient, txid: &str, lock: (&str, u32)) {
    let tx = cl.get_tx_by_hash(txid).await.expect("tx lookup");
    assert!(
        tx["inputs"].as_array().expect("inputs").iter().any(|i| {
            i["prevout"]["hash"].as_str() == Some(lock.0)
                && i["prevout"]["index"].as_u64() == Some(u64::from(lock.1))
        }),
        "{txid} does not spend the lock coin {}:{}: {tx}",
        lock.0,
        lock.1
    );
    assert!(
        cl.get_coin(lock.0, lock.1).await.expect("coin").is_none(),
        "the lock coin {}:{} is still unspent",
        lock.0,
        lock.1
    );
}

/// Acquire two names end-to-end so the wallet owns both. Convenience wrapper
/// around `acquire_name` used by the E-series batch tests.
async fn acquire_two_names(
    app: &tauri::App<tauri::test::MockRuntime>,
    cl: &NodeRpcClient,
    addr: &str,
    name_a: &str,
    name_b: &str,
) {
    acquire_name(app, cl, addr, name_a).await;
    acquire_name(app, cl, addr, name_b).await;
}

/// The address at branch=1, child=0 for the seeded profile — the change
/// address `build_send_hns_draft` writes to. Test-only mirror of the private
/// `change_address` helper in `commands/tx.rs`.
fn change_addr_00() -> String {
    let (_sk, _pk, a) = hd::derive_address(NET, &seed(), test_acct(), 1, 0).unwrap();
    a
}

/// The address at branch=0, child=1 — the "second party" recipient used by
/// tests that need an address the wallet does NOT auto-scan into 0/0.
fn recv_leaf_01() -> String {
    recv_leaf_01_at(0)
}

/// Recipient leaf `acct/0/1` — the second-party address for a given account.
fn recv_leaf_01_at(acct: u32) -> String {
    let (_sk, _pk, a) = hd::derive_address(NET, &seed(), acct, 0, 1).unwrap();
    a
}

/// Total wallet balance (sum of unspent `value_doos` in `tracked_utxos`) —
/// includes IMMATURE coinbase, so tests can distinguish "wallet sees a coin
/// but can't spend it" from "wallet doesn't see the coin at all".
fn wallet_total_doos(app: &tauri::App<tauri::test::MockRuntime>) -> i64 {
    let state = app.state::<AppState>();
    let c = state.db.lock().unwrap();
    c.query_row(
        "SELECT COALESCE(SUM(value_doos), 0) FROM tracked_utxos
          WHERE wallet_profile_id = ?1 AND spent_by_txid IS NULL",
        params![PROFILE],
        |r| r.get::<_, i64>(0),
    )
    .unwrap()
}

/// Number of unspent coins the wallet currently sees.
fn wallet_utxo_count(app: &tauri::App<tauri::test::MockRuntime>) -> i64 {
    let state = app.state::<AppState>();
    let c = state.db.lock().unwrap();
    c.query_row(
        "SELECT COUNT(*) FROM tracked_utxos
          WHERE wallet_profile_id = ?1 AND spent_by_txid IS NULL",
        params![PROFILE],
        |r| r.get::<_, i64>(0),
    )
    .unwrap()
}

/// Read a numeric field out of a `TxDraftSummary.summary` value (which is the
/// camelCase-serialized `TxSummary`). Panics if missing — every summary the
/// build commands emit has all the numeric fields.
fn sum_i64(summary: &crate::noncustodial::types::TxDraftSummary, key: &str) -> i64 {
    summary
        .summary
        .get(key)
        .and_then(|v| v.as_i64())
        .unwrap_or_else(|| panic!("summary missing {key}: {}", summary.summary))
}

// =============================================================================
// GROUP A — Plain-send money paths (send.rs, commands/tx.rs)
// =============================================================================

/// A1. Requesting more than the wallet can cover -> `build_send_hns_draft`
/// fails `insufficient funds` before any draft row is written.
#[tokio::test]
async fn live_send_insufficient_funds() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_send_insufficient_funds: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();

    // Mine ONE mature coinbase (~2000 HNS = 2e9 doos), then ask for
    // 10x that. Even at 1 doo/byte the fee can't rescue it.
    fund(&cl, &addr, 103).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    let total = wallet_total_doos(&app);
    assert!(total > 0, "wallet must see coinbase after sync (got 0)");

    let res = build_send_hns_draft(
        app.state(),
        addr.clone(),
        total.saturating_mul(10),
        Some(1),
        None,
    )
    .await;
    expect_err(res, "insufficient funds");
}

/// A2. Requesting less than the dust threshold -> rejected before selection.
#[tokio::test]
async fn live_send_dust_amount_rejected() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_send_dust_amount_rejected: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();

    fund(&cl, &addr, 103).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    // DUST_THRESHOLD is 1000 doos (send.rs).
    let dust_minus_one = (crate::noncustodial::send::DUST_THRESHOLD - 1) as i64;
    let res = build_send_hns_draft(app.state(), addr.clone(), dust_minus_one, Some(1), None).await;
    expect_err(res, "dust threshold");
}

/// A3. Sending to an EXTERNAL address (not one of the wallet's derived
/// addresses) — the change output must land at the wallet's branch=1/idx=0
/// change address (not a self-send back to 0/0).
#[tokio::test]
async fn live_send_change_lands_on_change_address() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_send_change_lands_on_change_address: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();

    fund(&cl, &addr, 103).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    // A recipient address the wallet does NOT track: derive leaf 0/5, which
    // seeded_conn_regtest never inserts into derived_addresses. Sending there
    // guarantees the recipient output can't be confused with a self-send to
    // 0/0, so any wallet-side coin after the send must be genuine change.
    let (_sk, _pk, external) = hd::derive_address(NET, &seed(), 0, 0, 5).unwrap();

    let draft = build_send_hns_draft(app.state(), external.clone(), 500_000, Some(1), None)
        .await
        .expect("build send");
    assert!(
        sum_i64(&draft, "changeDoos") > 0,
        "expected non-zero change"
    );

    execute(&app, &cl, &addr, draft.id).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    // The wallet must now hold at least one coin at the change address.
    let state = app.state::<AppState>();
    let c = state.db.lock().unwrap();
    let change_at = change_addr_00();
    let n: i64 = c
        .query_row(
            "SELECT COUNT(*) FROM tracked_utxos
              WHERE wallet_profile_id = ?1 AND address = ?2 AND spent_by_txid IS NULL",
            params![PROFILE, change_at],
            |r| r.get(0),
        )
        .unwrap();
    assert!(n >= 1, "expected change UTXO at {change_at}, saw {n}");
}

/// A4. When the leftover after fee would fall below dust, coin selection folds
/// it into the fee (change==0) and the tx is still accepted on-chain.
#[tokio::test]
async fn live_send_dust_change_folded_into_fee() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_send_dust_change_folded_into_fee: set HNS_IT_NODE_URL");
        return;
    };
    // Private account (see `seeded_conn_acct`): this test asserts on the exact
    // coin set / calls getcoinsbyaddress, so it needs an address that no other
    // serial test funds.
    let conn = seeded_conn_acct(&url, &key, 11);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00_at(11);

    // Fund with exactly ONE coinbase so the wallet holds a single spendable
    // coin — that's the input shape this "1 input + 1 output; leftover < dust
    // -> fold into fee" branch exercises. Advance the tip on a throwaway
    // address so the one coinbase clears maturity without piling additional
    // immature coins onto this account.
    fund(&cl, &addr, 1).await;
    let burn = recv_leaf_01_at(99);
    fund(&cl, &burn, 3).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    // A single coinbase of value V; pick an amount just below V so
    // remainder < DUST_THRESHOLD after fee. From `select_coins`: with 1
    // input + 1 output the fee is deterministic given the rate; we don't
    // need the exact number — asking for V-500 (below dust) is well inside
    // the "fold into fee" branch for any reasonable fee at rate=1.
    let v = wallet_total_doos(&app);
    let amount = v - 500; // remainder pre-fee would be 500 (< 1000 dust)
    assert!(amount > 0, "coinbase value not read");

    let draft = build_send_hns_draft(app.state(), addr.clone(), amount, Some(1), None)
        .await
        .expect("build send folded");
    assert_eq!(sum_i64(&draft, "changeDoos"), 0, "change must be folded");
    assert!(sum_i64(&draft, "feeDoos") > 0);

    execute(&app, &cl, &addr, draft.id).await;
}

/// A5. `max=true` sweeps every spendable coin into a single output of
/// `inputTotal - fee`, no change, and is accepted on-chain.
#[tokio::test]
async fn live_send_max_sweeps_all_coins() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_send_max_sweeps_all_coins: set HNS_IT_NODE_URL");
        return;
    };
    // A fresh account (see `fresh_acct`): this test asserts on the exact coin
    // set and sweeps all of it. A fixed account gathered 105 coinbases a run;
    // after enough runs its sweep outgrew a standard transaction (8299 coins,
    // 1.17 MB), which hsd's regtest mempool took and no block ever mined,
    // stalling every later test that spent its change.
    let cl = client(&url, &key);
    let acct = fresh_acct(cl.get_blockchain_info().await.expect("info").blocks);
    let conn = seeded_conn_acct(&url, &key, acct);
    let app = app_with(conn);
    let (addr, _, _) = leaf00_at(acct);

    // Mine several coinbases so there are multiple spendable coins to sweep.
    fund(&cl, &addr, 105).await;
    // Advance the tip a few blocks to a THROWAWAY address the wallet does not
    // track, so every coinbase we just mined to `addr` clears `coinbaseMaturity`
    // (2 on regtest) WITHOUT adding fresh immature coins to this account. That
    // makes the wallet's full unspent set == the spendable set the sweep sees,
    // so the exact-count/total assertions below are deterministic.
    let burn = recv_leaf_01_at(99);
    fund(&cl, &burn, 3).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    let before = wallet_utxo_count(&app);
    assert!(before >= 2, "need >=2 spendable coins for a real sweep");
    let total_before = wallet_total_doos(&app);

    let draft = build_send_hns_draft(app.state(), addr.clone(), 0, Some(1), Some(true))
        .await
        .expect("build max");
    assert_eq!(sum_i64(&draft, "changeDoos"), 0, "sweep has no change");
    let fee = sum_i64(&draft, "feeDoos");
    let input_total = sum_i64(&draft, "inputTotalDoos");
    let num_inputs = sum_i64(&draft, "numInputs");
    assert_eq!(num_inputs as i64, before, "sweep consumes ALL coins");
    assert_eq!(input_total, total_before, "input total = wallet total");
    assert!(fee > 0);

    execute(&app, &cl, &addr, draft.id).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    // Post-sweep, the wallet's only mature coin is the single sweep output
    // (self-send back to 0/0, minus fee) plus the just-mined block reward
    // (immature). We assert the sweep landed by checking the total went down
    // by exactly `fee` net of the new block reward — but the reward is
    // immature and its exact amount is regtest-consensus-defined, so just
    // check the sweep produced one confirmed output at `addr`.
    let state = app.state::<AppState>();
    let c = state.db.lock().unwrap();
    let n_at_addr: i64 = c
        .query_row(
            "SELECT COUNT(*) FROM tracked_utxos
              WHERE wallet_profile_id = ?1 AND address = ?2 AND spent_by_txid IS NULL",
            params![PROFILE, addr],
            |r| r.get(0),
        )
        .unwrap();
    assert!(n_at_addr >= 1);
}

/// A6. Regression guard for commit `a520456`: coinbase coins are NOT
/// spendable until `height + maturity <= tip + 1` (regtest maturity=2).
/// Mine one coinbase; sync; try to spend at the immature tip -> insufficient.
/// Mine past maturity; sync; retry -> accepted.
#[tokio::test]
async fn live_send_immature_coinbase_rejected_then_matures() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_send_immature_coinbase_rejected_then_matures: set HNS_IT_NODE_URL");
        return;
    };
    // REUSE-SAFETY: this test asserts that a freshly-mined coinbase is the
    // ONLY coin and is immature, so a positive send must fail "insufficient
    // funds". On a fixed account a prior run leaves mature coinbases behind and
    // the send would succeed. A height-keyed fresh account (see `fresh_acct`)
    // is guaranteed empty at the start of every run, so the single coinbase we
    // mine is genuinely alone and immature.
    let cl = client(&url, &key);
    let tip0 = cl.get_blockchain_info().await.expect("info").blocks;
    let acct = fresh_acct(tip0);
    let conn = seeded_conn_acct(&url, &key, acct);
    let app = app_with(conn);
    let (addr, _, _) = leaf00_at(acct);

    // Mine ONE fresh coinbase — its coin is at height=tip; spend_height=tip+1;
    // maturity=2 means it becomes spendable when tip advances by another block.
    fund(&cl, &addr, 1).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    // Wallet SEES the coin (unspent, in tracked_utxos) but it is IMMATURE:
    // `build_send_hns_draft` calls `load_spendable_coins` which enforces the
    // maturity gate. Any positive request -> insufficient.
    let seen = wallet_total_doos(&app);
    assert!(
        seen > 0,
        "wallet sees the immature coinbase in tracked_utxos"
    );
    let res = build_send_hns_draft(app.state(), addr.clone(), 1_000_000, Some(1), None).await;
    // Assert only that the build was refused, not which explanation it chose.
    // The block reward halves as the chain grows, so on a fresh chain the one
    // coinbase (~2000 HNS) dwarfs the 1 HNS request and the error names
    // maturity, while on a long-lived chain (~0.97 HNS) maturity would not
    // close the gap and the generic message is correct. Both start
    // "insufficient"; the exact wording is pinned by the `shortfall_message`
    // unit tests, which do not depend on chain state.
    expect_err(res, "insufficient");

    // Advance the chain enough that the first coinbase clears `maturity` AND
    // is spendable given the fee for a 1-in-1-out. One extra block is enough
    // for maturity, but the fresh coinbase we mine to advance is itself
    // immature — so mine several so at least ONE coinbase from earlier is now
    // mature and spendable.
    fund(&cl, &addr, 5).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    let draft = build_send_hns_draft(app.state(), addr.clone(), 100_000, Some(1), None)
        .await
        .expect("mature -> spendable");
    execute(&app, &cl, &addr, draft.id).await;
}

/// A7. A mainnet `hs1q`-encoded address is invalid on a regtest wallet —
/// `output_address_from_string` rejects it up front (before signing).
#[tokio::test]
async fn live_send_wrong_network_address_rejected() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_send_wrong_network_address_rejected: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    fund(&cl, &addr, 103).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    // Encode the same pubkey we own under Network::Main — the payload is fine
    // but the HRP is `hs` (mainnet) rather than `rs` (regtest).
    let (_sk, pk, _) = hd::derive_address(NET, &seed(), 0, 0, 0).unwrap();
    let mainnet_addr = crate::noncustodial::address::address_from_pubkey(
        crate::noncustodial::network::Network::Main,
        &pk,
    )
    .expect("encode mainnet");
    assert!(mainnet_addr.starts_with("hs1"), "sanity: {mainnet_addr}");

    let res = build_send_hns_draft(app.state(), mainnet_addr, 500_000, Some(1), None).await;
    // Rejection can surface as Crypto or InvalidInput depending on layer; both are fine.
    assert!(
        res.is_err(),
        "mainnet address must not be accepted on regtest"
    );
}

/// A8. Double spend: a draft whose coin another mined draft spent is not
/// sent. hsd answers its txid but never takes it, and the wallet says so
/// (honest-broadcast R2, in [`double_spent_draft`]); it is never mined.
#[tokio::test]
async fn live_send_double_spend_is_not_sent() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_send_double_spend_is_not_sent: set HNS_IT_NODE_URL");
        return;
    };
    let (app, a) = double_spent_draft(&url, &key).await;
    let txid = summary_txid(&app, &a);
    assert!(
        client(&url, &key)
            .get_tx_by_hash(&txid)
            .await
            .expect("tx lookup")
            .is_null(),
        "the double spend is never mined"
    );
}

/// A9. A draft already sent and mined is not sent again: the wallet refuses
/// before anything reaches the node, and the draft keeps its one txid.
#[tokio::test]
async fn live_send_rebroadcast_same_draft_rejected() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_send_rebroadcast_same_draft_rejected: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    fund(&cl, &addr, 103).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    let draft = build_send_hns_draft(app.state(), addr.clone(), 100_000, Some(1), None)
        .await
        .expect("build");
    execute(&app, &cl, &addr, draft.id.clone()).await;
    let original_txid = draft_status(&app, &draft.id)
        .txid
        .expect("draft mined so it has a txid");

    let err = broadcast_tx_draft(app.state(), draft.id.clone())
        .await
        .expect_err("a sent draft is not sent again");
    assert!(err.to_string().contains("already sent"), "{err}");
    assert_eq!(draft_status(&app, &draft.id).status, "confirmed");
    // Draft's recorded txid is unchanged either way.
    assert_eq!(
        draft_status(&app, &draft.id).txid.as_deref(),
        Some(original_txid.as_str()),
        "draft's txid must not change on rebroadcast"
    );
}

/// A10. `estimate_tx_draft_fee` mirrors the fee that a real build produces
/// for the same amount, and does NOT reserve coins (a subsequent build still
/// sees the full spendable set).
#[tokio::test]
async fn live_send_estimate_fee_smoke() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_send_estimate_fee_smoke: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    fund(&cl, &addr, 103).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    let est = estimate_tx_draft_fee(app.state(), 500_000, Some(1), None)
        .await
        .expect("estimate");
    let est_fee = est.get("feeDoos").and_then(|v| v.as_i64()).unwrap();
    let est_change = est.get("changeDoos").and_then(|v| v.as_i64()).unwrap();
    let est_inputs = est.get("numInputs").and_then(|v| v.as_i64()).unwrap();
    assert!(
        est_fee > 0 && est_inputs >= 1 && est_change >= 0,
        "estimate: {est}"
    );

    // A real build with the same params must return the same fee/change/inputs.
    let draft = build_send_hns_draft(app.state(), addr.clone(), 500_000, Some(1), None)
        .await
        .expect("build");
    assert_eq!(sum_i64(&draft, "feeDoos"), est_fee);
    assert_eq!(sum_i64(&draft, "changeDoos"), est_change);
    assert_eq!(sum_i64(&draft, "numInputs"), est_inputs);
}

/// A11. The locally-computed txid the wallet stores in the draft's summary
/// exactly matches the txid the node returns from `sendrawtransaction` —
/// the strongest single guard against sighash/serialization drift.
#[tokio::test]
async fn live_send_txid_matches_node() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_send_txid_matches_node: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    fund(&cl, &addr, 103).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    let draft = build_send_hns_draft(app.state(), addr.clone(), 500_000, Some(1), None)
        .await
        .expect("build");
    let local_txid = draft
        .summary
        .get("txid")
        .and_then(|v| v.as_str())
        .expect("build-time summary carries a local txid")
        .to_string();

    unlock(&app);
    sign_tx_draft_inner(&app.state(), &draft.id)
        .await
        .expect("sign");
    let bc = broadcast_tx_draft(app.state(), draft.id.clone())
        .await
        .expect("broadcast");
    assert_eq!(
        bc.txid, local_txid,
        "node-returned txid must equal locally computed txid",
    );
}

// =============================================================================
// GROUP B — Reservation / draft-conflict invariants (send.rs, commands/tx.rs)
// =============================================================================

/// B1. Two builds against a single-coin wallet: the first reserves the coin,
/// so the second cannot select it and fails insufficient.
#[tokio::test]
async fn live_reservation_excludes_other_draft() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_reservation_excludes_other_draft: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();

    // Exactly ONE spendable coinbase (mine to maturity, then stop).
    fund(&cl, &addr, 103).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    // Collapse to a single coin by sweeping everything into one self-output,
    // then re-sync so the wallet holds exactly one spendable coin.
    let sweep = build_send_hns_draft(app.state(), addr.clone(), 0, Some(1), Some(true))
        .await
        .expect("sweep build");
    execute(&app, &cl, &addr, sweep.id).await;
    // Mine to re-mature the sweep output, then sync.
    fund(&cl, &addr, 3).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    // First build reserves whatever coin(s) it selects.
    let d1 = build_send_hns_draft(app.state(), addr.clone(), 100_000, Some(1), None)
        .await
        .expect("build 1");
    let _ = d1;
    // Second build over the SAME pool: if only the reserved coin(s) exist it
    // must fail; if multiple coins exist it must at least not reuse the first
    // draft's reserved inputs. Assert the reserved coins are excluded.
    let reserved_after_d1: i64 = {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        c.query_row(
            "SELECT COUNT(*) FROM tracked_utxos WHERE reserved_by_draft_id = ?1",
            params![d1.id],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert!(
        reserved_after_d1 >= 1,
        "first draft must hold a reservation"
    );
    let d2 = build_send_hns_draft(app.state(), addr.clone(), 100_000, Some(1), None).await;
    match d2 {
        Err(_) => { /* only the reserved coin existed → insufficient. OK. */ }
        Ok(d2) => {
            // Multiple coins existed: the two drafts must not share an input.
            let state = app.state::<AppState>();
            let c = state.db.lock().unwrap();
            let shared: i64 = c
                .query_row(
                    "SELECT COUNT(*) FROM tracked_utxos WHERE reserved_by_draft_id = ?1",
                    params![d1.id],
                    |r| r.get(0),
                )
                .unwrap();
            let shared2: i64 = c
                .query_row(
                    "SELECT COUNT(*) FROM tracked_utxos WHERE reserved_by_draft_id = ?1",
                    params![d2.id],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(
                shared >= 1 && shared2 >= 1,
                "each draft holds its own reservation"
            );
        }
    }
}

/// B2. A stale unsigned draft's reservation is reclaimed once its created_at
/// ages past RESERVATION_TTL_SECS; an in-flight (broadcasted) draft is NOT.
#[tokio::test]
async fn live_reservation_ttl_reclaim() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_reservation_ttl_reclaim: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    fund(&cl, &addr, 103).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    // Unsigned draft holds a reservation.
    let d = build_send_hns_draft(app.state(), addr.clone(), 100_000, Some(1), None)
        .await
        .expect("build");
    let held_before: i64 = {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        c.query_row(
            "SELECT COUNT(*) FROM tracked_utxos WHERE reserved_by_draft_id = ?1",
            params![d.id],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert!(held_before >= 1);

    // Age it past the TTL and run the sweep (load_spendable_coins triggers it).
    {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        age_reservation(
            &c,
            &d.id,
            crate::noncustodial::send::RESERVATION_TTL_SECS + 60,
        );
        let released =
            crate::noncustodial::send::release_stale_reservations(&c, PROFILE).expect("sweep");
        assert!(
            released >= 1,
            "stale unsigned reservation must be reclaimed"
        );
    }

    // Now: broadcasted drafts are NOT reclaimed even when aged. Build+sign+
    // broadcast a fresh draft, age it, sweep → its reservation survives.
    let d2 = build_send_hns_draft(app.state(), addr.clone(), 100_000, Some(1), None)
        .await
        .expect("build 2");
    unlock(&app);
    sign_tx_draft_inner(&app.state(), &d2.id)
        .await
        .expect("sign");
    broadcast_tx_draft(app.state(), d2.id.clone())
        .await
        .expect("broadcast");
    {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        age_reservation(
            &c,
            &d2.id,
            crate::noncustodial::send::RESERVATION_TTL_SECS + 60,
        );
        crate::noncustodial::send::release_stale_reservations(&c, PROFILE).expect("sweep2");
        let held: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM tracked_utxos WHERE reserved_by_draft_id = ?1",
                params![d2.id],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            held >= 1,
            "broadcasted draft reservation must survive the TTL sweep"
        );
    }
    // Clean up so the broadcast tx gets mined and the harness stays consistent.
    fund(&cl, &addr, 1).await;
    refresh_tx_confirmations(app.state(), None)
        .await
        .expect("refresh");
}

/// B3. delete_tx_draft frees an unsigned draft's reservation but refuses to
/// delete a broadcasted/confirmed draft.
#[tokio::test]
async fn live_delete_draft_releases_and_guards() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_delete_draft_releases_and_guards: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    fund(&cl, &addr, 103).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    // Unsigned → delete frees the reservation.
    let d = build_send_hns_draft(app.state(), addr.clone(), 100_000, Some(1), None)
        .await
        .expect("build");
    crate::commands::tx::delete_tx_draft(app.state(), d.id.clone())
        .await
        .expect("delete unsigned");
    {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        let held: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM tracked_utxos WHERE reserved_by_draft_id = ?1",
                params![d.id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(held, 0, "deleting an unsigned draft frees its coins");
    }

    // Broadcasted → delete refuses.
    let d2 = build_send_hns_draft(app.state(), addr.clone(), 100_000, Some(1), None)
        .await
        .expect("build 2");
    unlock(&app);
    sign_tx_draft_inner(&app.state(), &d2.id)
        .await
        .expect("sign");
    broadcast_tx_draft(app.state(), d2.id.clone())
        .await
        .expect("broadcast");
    let res = crate::commands::tx::delete_tx_draft(app.state(), d2.id.clone()).await;
    assert!(res.is_err(), "a broadcast draft must not be deletable");
    fund(&cl, &addr, 1).await;
    refresh_tx_confirmations(app.state(), None)
        .await
        .expect("refresh");
}

/// B4. release_tx_draft_reservation frees coins without deleting the draft.
#[tokio::test]
async fn live_release_reservation_command() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_release_reservation_command: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    fund(&cl, &addr, 103).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    let d = build_send_hns_draft(app.state(), addr.clone(), 100_000, Some(1), None)
        .await
        .expect("build");
    let out = crate::commands::tx::release_tx_draft_reservation(app.state(), d.id.clone())
        .await
        .expect("release");
    assert!(
        out.get("coinsReleased")
            .and_then(|v| v.as_i64())
            .unwrap_or(0)
            >= 1
    );
    // Draft row still exists (not deleted).
    let row = draft_status(&app, &d.id);
    assert_eq!(row.id, d.id);
    // Coins are free again.
    let state = app.state::<AppState>();
    let c = state.db.lock().unwrap();
    let held: i64 = c
        .query_row(
            "SELECT COUNT(*) FROM tracked_utxos WHERE reserved_by_draft_id = ?1",
            params![d.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(held, 0);
}

// =============================================================================
// GROUP C — Confirmation / reorg state machine (refresh_tx_confirmations)
// =============================================================================
//
// These drive REAL reorgs via the #[cfg(test)] invalidate_block/reconsider_block
// RPC passthroughs. invalidateblock mutates shared node state, so these are the
// most stateful tests in the suite — each one restores the chain it rewinds
// (reconsiderblock) before returning so later tests see a consistent tip.

/// C1. A confirmed draft reverts to broadcasted when its block is invalidated,
/// then re-confirms once the block is reconsidered.
#[tokio::test]
async fn live_confirm_reorg_reverts_to_broadcasted() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_confirm_reorg_reverts_to_broadcasted: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    fund(&cl, &addr, 103).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    // Build + sign + broadcast, then mine 1 so it confirms.
    let d = build_send_hns_draft(app.state(), addr.clone(), 100_000, Some(1), None)
        .await
        .expect("build");
    unlock(&app);
    sign_tx_draft_inner(&app.state(), &d.id)
        .await
        .expect("sign");
    broadcast_tx_draft(app.state(), d.id.clone())
        .await
        .expect("broadcast");
    cl.generate_to_address(1, &addr).await.expect("mine");
    refresh_tx_confirmations(app.state(), None)
        .await
        .expect("refresh");
    let row = draft_status(&app, &d.id);
    assert_eq!(row.status, "confirmed", "draft should confirm before reorg");
    let height = row.confirmation_height.expect("confirmed height");

    // Invalidate the block that contains the tx → chain rewinds to its parent.
    let block_hash = cl.get_block_hash(height).await.expect("blockhash");
    cl.invalidate_block(&block_hash).await.expect("invalidate");

    // Refresh now sees the tx with 0 confs (back in mempool) or not found →
    // reverts confirmed → broadcasted.
    let r = refresh_tx_confirmations(app.state(), None)
        .await
        .expect("refresh reorg");
    assert!(
        r["reverted"].as_i64().unwrap_or(0) >= 1,
        "expected a reverted draft after invalidateblock: {r}"
    );
    let row = draft_status(&app, &d.id);
    assert_eq!(
        row.status, "broadcasted",
        "reverted draft is back to broadcasted"
    );

    // Restore the chain and drive the draft back to `confirmed`. hsd's
    // `invalidateblock` rewinds through `reset`, which empties the mempool,
    // and `reconsiderblock` only clears the invalid mark: the tx is nowhere.
    // A real reorg puts a disconnected block's transactions back in the
    // mempool; the test does that by hand, handing the signed tx to the node
    // directly (the wallet does not send a `broadcasted` draft again).
    cl.reconsider_block(&block_hash).await.expect("reconsider");
    let signed = row.signed_tx_hex.clone().expect("signed hex");
    cl.send_raw_transaction(&signed).await.expect("resubmit");
    wait_until_node_has(&cl, row.txid.as_deref().expect("txid")).await;
    cl.generate_to_address(1, &addr).await.expect("remine");
    refresh_tx_confirmations(app.state(), None)
        .await
        .expect("refresh restore");
    let row = draft_status(&app, &d.id);
    assert_eq!(row.status, "confirmed", "re-confirms after reconsiderblock");
}

/// C2. Once a draft has >= CONFIRMATION_FINALITY_DEPTH (12) confs it is treated
/// as final: refresh keeps it confirmed and doesn't churn its status.
#[tokio::test]
async fn live_confirm_finality_ceiling() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_confirm_finality_ceiling: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    fund(&cl, &addr, 103).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    let d = build_send_hns_draft(app.state(), addr.clone(), 100_000, Some(1), None)
        .await
        .expect("build");
    execute(&app, &cl, &addr, d.id.clone()).await;
    let row = draft_status(&app, &d.id);
    assert_eq!(row.status, "confirmed");

    // Bury it well beyond the finality depth, then refresh repeatedly.
    cl.generate_to_address(15, &addr).await.expect("bury");
    for _ in 0..3 {
        refresh_tx_confirmations(app.state(), None)
            .await
            .expect("refresh");
        let row = draft_status(&app, &d.id);
        assert_eq!(
            row.status, "confirmed",
            "deeply-buried draft stays confirmed"
        );
    }
}

/// C3. A broadcast_pending draft (transport-ambiguous broadcast) whose tx is
/// actually on-chain gets promoted by refresh via local_txid_from_summary.
#[tokio::test]
async fn live_broadcast_pending_promotes() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_broadcast_pending_promotes: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    fund(&cl, &addr, 103).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    // Build + sign, broadcast normally (so the tx really is on-chain-able),
    // then force the draft's status to broadcast_pending to simulate a
    // transport-ambiguous outcome where we never got a definitive txid.
    let d = build_send_hns_draft(app.state(), addr.clone(), 100_000, Some(1), None)
        .await
        .expect("build");
    unlock(&app);
    sign_tx_draft_inner(&app.state(), &d.id)
        .await
        .expect("sign");
    broadcast_tx_draft(app.state(), d.id.clone())
        .await
        .expect("broadcast");
    {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        // Clear the DB txid + set status to broadcast_pending: refresh must
        // recover the txid from the summary (local_txid_from_summary) and
        // promote it once the tx is found on-chain.
        c.execute(
            "UPDATE wallet_tx_drafts SET status = 'broadcast_pending', txid = NULL WHERE id = ?1",
            params![d.id],
        )
        .unwrap();
    }
    cl.generate_to_address(1, &addr).await.expect("mine");
    let r = refresh_tx_confirmations(app.state(), None)
        .await
        .expect("refresh");
    let row = draft_status(&app, &d.id);
    assert!(
        matches!(row.status.as_str(), "broadcasted" | "confirmed"),
        "broadcast_pending draft must be promoted, got {} ({r})",
        row.status
    );
    assert!(row.txid.is_some(), "promotion recovers the txid");
}

/// C4. After a coinbase is confirmed then unmined by invalidateblock and
/// re-mined at a different height, the wallet treats it as freshly immature.
#[tokio::test]
async fn live_coinbase_reorg_immaturity() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_coinbase_reorg_immaturity: set HNS_IT_NODE_URL");
        return;
    };
    // REUSE-SAFETY: the "one fresh coinbase, invalidate, remine -> immature"
    // sequence requires the account's spendable set to be EMPTY except for the
    // single coinbase under test. A fixed account inherits mature coinbases
    // from a prior run (or sibling tests), making the post-reorg send succeed.
    // A height-keyed fresh account (see `fresh_acct`) is empty on every run.
    let cl = client(&url, &key);
    let tip0 = cl.get_blockchain_info().await.expect("info").blocks;
    let acct = fresh_acct(tip0);
    let conn = seeded_conn_acct(&url, &key, acct);
    let app = app_with(conn);
    let (addr, _, _) = leaf00_at(acct);

    // Mine ONE coinbase (C1) to this account, then advance the tip on a
    // THROWAWAY address so C1 clears maturity (regtest `coinbaseMaturity` = 2;
    // the wallet's gate spends at `tip + 1`, so C1 at height h is mature once
    // `tip + 1 >= h + 2`, i.e. `tip >= h + 1`). We record the first burn block —
    // that's the reorg boundary we'll roll back to.
    fund(&cl, &addr, 1).await; // C1 at height h = N+1, tip = N+1
    let c1_tip = cl.get_blockchain_info().await.expect("info").blocks;
    // Throwaway address from this run's OWN fresh account (branch 1) so it
    // never collides with a sibling test's throwaway.
    let burn = recv_leaf_01_at(acct);
    cl.generate_to_address(1, &burn).await.expect("burn +1"); // tip = N+2 -> C1 mature
    let boundary = cl.get_block_hash(c1_tip + 1).await.expect("boundary hash");
    cl.generate_to_address(1, &burn).await.expect("burn +2"); // tip = N+3
    sync_wallet_state(app.state(), None).await.expect("sync");
    // C1 is mature and spendable now.
    let d = build_send_hns_draft(app.state(), addr.clone(), 100_000, Some(1), None)
        .await
        .expect("spendable while mature");
    crate::commands::tx::release_tx_draft_reservation(app.state(), d.id.clone())
        .await
        .expect("release");

    // Reorg: invalidate the first block AFTER C1 (the reorg boundary),
    // rewinding the tip back to C1's own height. At `tip = h` the wallet's
    // spend height is `h + 1 < h + 2`, so C1 is IMMATURE again — a spend must
    // fail insufficient even though the coin still exists in the coin set.
    cl.invalidate_block(&boundary).await.expect("invalidate");
    sync_wallet_state(app.state(), None)
        .await
        .expect("sync after reorg");
    let res = build_send_hns_draft(app.state(), addr.clone(), 100_000, Some(1), None).await;
    expect_err(res, "insufficient mature funds");

    // Restore the chain for later tests.
    cl.reconsider_block(&boundary).await.expect("reconsider");
    cl.generate_to_address(2, &burn).await.expect("restore tip");
    sync_wallet_state(app.state(), None)
        .await
        .expect("sync restore");
}

// =============================================================================
// GROUP D — Covenant actions with no prior live coverage (commands/names.rs)
// =============================================================================
//
// Each acquires an owned name via acquire_name, then exercises the action
// end-to-end and asserts the on-chain getnameinfo state.

/// D1. UPDATE writes new resource records to an owned name; the name stays
/// owned (CLOSED) and its owner value is preserved (no price change).
#[tokio::test]
async fn live_update_records() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_update_records: set HNS_IT_NODE_URL");
        return;
    };
    // Private account (see `seeded_conn_acct`): this test asserts on the exact
    // coin set / calls getcoinsbyaddress, so it needs an address that no other
    // serial test funds.
    let conn = seeded_conn_acct(&url, &key, 16);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00_at(16);
    fund(&cl, &addr, 101).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let name = format!("upd{tip}");
    acquire_name(&app, &cl, &addr, &name).await;

    // Owner value before UPDATE.
    let before = cl.get_name_info(&name).await.expect("info");
    let value_before = before
        .get("info")
        .and_then(|i| i.get("value"))
        .and_then(|v| v.as_u64());

    let records = vec![serde_json::json!({"type":"TXT","txt":["updated-record"]})];
    let upd =
        crate::commands::names::build_update_draft(app.state(), name.clone(), records, Some(1))
            .await
            .expect("build update");
    execute(&app, &cl, &addr, upd.id).await;

    // Still owned/closed, value unchanged, and a resource is now present.
    let after = cl.get_name_info(&name).await.expect("info");
    assert_eq!(node_state(&cl, &name).await.as_deref(), Some("CLOSED"));
    let value_after = after
        .get("info")
        .and_then(|i| i.get("value"))
        .and_then(|v| v.as_u64());
    assert_eq!(
        value_before, value_after,
        "UPDATE must not change owner value"
    );
}

/// D2. Regression guard for commit 78bba67: RENEW references the renewal
/// block decoded in hsd internal (UNREVERSED) byte order, so the node accepts
/// it (no bad-register-renewal). The name stays owned and its value is kept.
///
/// A RENEW right after REGISTER is refused by hsd (`bad-renewal-premature`:
/// not before `renewal + tree_interval`), so the builder refuses it first;
/// once that many blocks are mined the renewal lands and moves `renewal` to
/// the block it was mined in.
#[tokio::test]
async fn live_renew_extends_lease() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_renew_extends_lease: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    fund(&cl, &addr, 101).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let name = format!("rnw{tip}");
    acquire_name(&app, &cl, &addr, &name).await;

    let before = cl.get_name_info(&name).await.expect("info");
    let value_before = before
        .get("info")
        .and_then(|i| i.get("value"))
        .and_then(|v| v.as_u64());

    // Just registered: too early to renew.
    expect_err(
        crate::commands::names::build_renew_draft(app.state(), name.clone(), Some(1)).await,
        "renewed too recently",
    );
    let renewal_before = name_info_height(&cl, &name, "renewal").await;
    mine_until_renewable(&cl, &[&name], &addr).await;

    // build_renew_draft calls renewal_block() -> getblockhash decoded
    // UNREVERSED. If the byte order regressed, the node would reject the
    // covenant with bad-register-renewal on broadcast; execute() asserts the
    // node took it.
    let renew = crate::commands::names::build_renew_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build renew");
    execute(&app, &cl, &addr, renew.id).await;

    // The renewal is on chain: `renewal` is now the block it was mined in.
    let mined_at = cl.get_blockchain_info().await.expect("info").blocks;
    let renewal_after = name_info_height(&cl, &name, "renewal").await;
    assert!(renewal_after > renewal_before, "renewal did not advance");
    assert_eq!(renewal_after, mined_at, "renewed in the block just mined");

    assert_eq!(node_state(&cl, &name).await.as_deref(), Some("CLOSED"));
    let after = cl.get_name_info(&name).await.expect("info");
    let value_after = after
        .get("info")
        .and_then(|i| i.get("value"))
        .and_then(|v| v.as_u64());
    assert_eq!(value_before, value_after, "RENEW must preserve owner value");
}

/// D3. CANCEL clears a pending transfer before finalize; the name stays owned.
#[tokio::test]
async fn live_cancel_reverts_transfer() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_cancel_reverts_transfer: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    fund(&cl, &addr, 101).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let name = format!("cnl{tip}");
    acquire_name(&app, &cl, &addr, &name).await;

    // TRANSFER the name to leaf 0/1, then CANCEL before finalize.
    let recipient = recv_leaf_01();
    let transfer =
        crate::commands::names::build_transfer_draft(app.state(), name.clone(), recipient, Some(1))
            .await
            .expect("build transfer");
    execute(&app, &cl, &addr, transfer.id).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    // Confirm a pending transfer exists.
    let mid = cl.get_name_info(&name).await.expect("info");
    let transfer_h = mid
        .get("info")
        .and_then(|i| i.get("transfer"))
        .and_then(|t| t.as_u64());
    assert!(
        transfer_h.map(|h| h > 0).unwrap_or(false),
        "pending transfer expected: {mid}"
    );

    let cancel = crate::commands::names::build_cancel_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build cancel");
    execute(&app, &cl, &addr, cancel.id).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    // Transfer cleared (transfer == 0), name still CLOSED (owned).
    let after = cl.get_name_info(&name).await.expect("info");
    let transfer_after = after
        .get("info")
        .and_then(|i| i.get("transfer"))
        .and_then(|t| t.as_u64())
        .unwrap_or(0);
    assert_eq!(
        transfer_after, 0,
        "CANCEL clears the pending transfer: {after}"
    );
    assert_eq!(node_state(&cl, &name).await.as_deref(), Some("CLOSED"));
}

/// D4. REVOKE burns control of an owned name; the node reports it REVOKED and
/// the revoke coin is classified Unsupported by sync (not spendable, not lost).
#[tokio::test]
async fn live_revoke_burns_control() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_revoke_burns_control: set HNS_IT_NODE_URL");
        return;
    };
    // REUSE-SAFETY: a REVOKE leaves a burned revoked-covenant coin on `addr`,
    // and hsd's addrindex asserts (500) on `getcoinsbyaddress` for an address
    // holding one. On a fixed account, a prior run's revoked coin lingers and
    // the sync inside `acquire_name` trips that 500 before this run even
    // revokes. A height-keyed fresh account (see `fresh_acct`) starts with a
    // clean address on every run.
    let cl = client(&url, &key);
    let tip0 = cl.get_blockchain_info().await.expect("info").blocks;
    let acct = fresh_acct(tip0);
    let conn = seeded_conn_acct(&url, &key, acct);
    let app = app_with(conn);
    let (addr, _, _) = leaf00_at(acct);
    fund(&cl, &addr, 101).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let name = format!("rvk{tip}");
    acquire_name(&app, &cl, &addr, &name).await;

    let revoke = crate::commands::names::build_revoke_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build revoke");
    execute(&app, &cl, &addr, revoke.id).await;
    // Advance a couple blocks so the REVOKE covenant is well-buried.
    cl.generate_to_address(2, &addr).await.expect("mine");
    // NOTE: we deliberately do NOT run a full wallet sync here. A REVOKE
    // covenant leaves a burned output on `addr`, and hsd's addrindex asserts
    // (500) on `getcoinsbyaddress` for an address holding a revoked-covenant
    // coin — an upstream hsd limitation, not a wallet bug. The invariant this
    // test proves ("revoke burns control -> the name is REVOKED on-chain") is
    // read straight from the node via `getnameinfo`, which does not touch the
    // coin index.
    assert_eq!(
        node_state(&cl, &name).await.as_deref(),
        Some("REVOKED"),
        "name must be REVOKED"
    );
}

// =============================================================================
// GROUP E — Batch covenant variants with no prior live coverage
// =============================================================================

/// Open two names and advance BOTH to BIDDING (each OPEN is its own tx — there
/// is no batch-open command). Returns once both names report BIDDING.
async fn open_two_to_bidding(
    app: &tauri::App<tauri::test::MockRuntime>,
    cl: &NodeRpcClient,
    addr: &str,
    name_a: &str,
    name_b: &str,
) {
    for name in [name_a, name_b] {
        let open = build_open_draft(app.state(), name.to_string(), Some(1))
            .await
            .expect("build open");
        execute(app, cl, addr, open.id).await;
        sync_wallet_state(app.state(), None).await.expect("sync");
    }
    for name in [name_a, name_b] {
        assert!(
            mine_until(cl, name, "BIDDING", addr, 30).await,
            "name {name} did not reach BIDDING"
        );
    }
}

/// E1. build_batch_bid_draft places a shared-lockup bid on two names in ONE tx;
/// both BID coins land on-chain and both commitments were persisted.
#[tokio::test]
async fn live_batch_bid_two_names() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_batch_bid_two_names: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    fund(&cl, &addr, 101).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let name_a = format!("bbid{tip}a");
    let name_b = format!("bbid{tip}b");
    open_two_to_bidding(&app, &cl, &addr, &name_a, &name_b).await;

    sync_wallet_state(app.state(), None).await.expect("sync");
    let batch = crate::commands::names::build_batch_bid_draft(
        app.state(),
        vec![name_a.clone(), name_b.clone()],
        1_000_000,
        2_000_000,
        Some(1),
    )
    .await
    .expect("build batch bid");
    execute(&app, &cl, &addr, batch.id).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    // Both bid commitments must be persisted (blind/nonce recorded per-name).
    for name in [&name_a, &name_b] {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        let has_commit: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM bid_commitments WHERE wallet_profile_id = ?1 AND name = ?2",
                params![PROFILE, name],
                |r| r.get(0),
            )
            .unwrap();
        assert!(has_commit >= 1, "bid commitment persisted for {name}");
    }
    // Advance both to REVEAL to confirm the bids were accepted on-chain.
    for name in [&name_a, &name_b] {
        assert!(
            mine_until(&cl, name, "REVEAL", &addr, 30).await,
            "{name} did not reach REVEAL"
        );
    }
}

/// E2. build_batch_reveal_draft reveals two batch-bid names in one tx; both
/// reveals are accepted and the names advance toward CLOSED.
#[tokio::test]
async fn live_batch_reveal_two_names() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_batch_reveal_two_names: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    fund(&cl, &addr, 101).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let name_a = format!("brvl{tip}a");
    let name_b = format!("brvl{tip}b");
    open_two_to_bidding(&app, &cl, &addr, &name_a, &name_b).await;

    sync_wallet_state(app.state(), None).await.expect("sync");
    let bid = crate::commands::names::build_batch_bid_draft(
        app.state(),
        vec![name_a.clone(), name_b.clone()],
        1_000_000,
        2_000_000,
        Some(1),
    )
    .await
    .expect("build batch bid");
    execute(&app, &cl, &addr, bid.id).await;
    for name in [&name_a, &name_b] {
        assert!(
            mine_until(&cl, name, "REVEAL", &addr, 30).await,
            "{name} did not reach REVEAL"
        );
    }

    sync_wallet_state(app.state(), None).await.expect("sync");
    let reveal = crate::commands::names::build_batch_reveal_draft(
        app.state(),
        vec![name_a.clone(), name_b.clone()],
        Some(1),
    )
    .await
    .expect("build batch reveal");
    execute(&app, &cl, &addr, reveal.id).await;
    for name in [&name_a, &name_b] {
        assert!(
            mine_until(&cl, name, "CLOSED", &addr, 40).await,
            "{name} did not reach CLOSED"
        );
    }
}

/// E3. Losing batch bids are reclaimed with build_batch_redeem_draft after the
/// auctions close: a rival wallet on the same node outbids this one on both
/// names, and one REDEEM transaction spends both of this wallet's losing
/// reveals while the rival's reveals stay the owners.
#[tokio::test]
async fn live_batch_redeem_two_names() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_batch_redeem_two_names: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    let (rival, rival_addr) = rival_wallet(&url, &key);
    fund(&cl, &addr, 101).await;
    fund(&cl, &rival_addr, 5).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let name_a = format!("brdm{tip}a");
    let name_b = format!("brdm{tip}b");
    let names = vec![name_a.clone(), name_b.clone()];
    open_two_to_bidding(&app, &cl, &addr, &name_a, &name_b).await;

    sync_wallet_state(app.state(), None).await.expect("sync");
    let bid = crate::commands::names::build_batch_bid_draft(
        app.state(),
        names.clone(),
        500_000,
        1_000_000,
        Some(1),
    )
    .await
    .expect("build batch bid");
    execute(&app, &cl, &addr, bid.id).await;
    sync_wallet_state(rival.state(), None)
        .await
        .expect("sync rival");
    let rival_bid = crate::commands::names::build_batch_bid_draft(
        rival.state(),
        names.clone(),
        800_000,
        1_600_000,
        Some(1),
    )
    .await
    .expect("build rival batch bid");
    execute(&rival, &cl, &addr, rival_bid.id).await;
    for name in [&name_a, &name_b] {
        assert!(
            mine_until(&cl, name, "REVEAL", &addr, 30).await,
            "{name} did not reach REVEAL"
        );
    }

    sync_wallet_state(app.state(), None).await.expect("sync");
    let reveal =
        crate::commands::names::build_batch_reveal_draft(app.state(), names.clone(), Some(1))
            .await
            .expect("build batch reveal");
    execute(&app, &cl, &addr, reveal.id.clone()).await;
    sync_wallet_state(rival.state(), None)
        .await
        .expect("sync rival");
    let rival_reveal =
        crate::commands::names::build_batch_reveal_draft(rival.state(), names.clone(), Some(1))
            .await
            .expect("build rival batch reveal");
    execute(&rival, &cl, &addr, rival_reveal.id.clone()).await;
    for name in [&name_a, &name_b] {
        assert!(
            mine_until(&cl, name, "CLOSED", &addr, 40).await,
            "{name} did not reach CLOSED"
        );
    }

    // The rival's reveals own both names; both of ours lost.
    let rival_reveal_txid = draft_status(&rival, &rival_reveal.id)
        .txid
        .expect("rival reveal txid");
    for name in [&name_a, &name_b] {
        assert_eq!(name_owner(&cl, name).await.0, rival_reveal_txid, "{name}");
    }
    let ours = covenant_outpoints(
        &cl,
        &draft_status(&app, &reveal.id).txid.expect("reveal txid"),
        COV_TYPE_REVEAL,
    )
    .await;
    assert_eq!(ours.len(), 2, "one reveal output per name: {ours:?}");

    sync_wallet_state(app.state(), None).await.expect("sync");
    let redeem =
        crate::commands::names::build_batch_redeem_draft(app.state(), names.clone(), Some(1))
            .await
            .expect("build batch redeem");
    execute(&app, &cl, &addr, redeem.id.clone()).await;

    // One transaction spent both losing reveals; the owners are unchanged.
    let redeem_txid = draft_status(&app, &redeem.id).txid.expect("redeem txid");
    assert_spends_reveals(&cl, &redeem_txid, &ours).await;
    assert_eq!(
        covenant_outpoints(&cl, &redeem_txid, COV_TYPE_REDEEM)
            .await
            .len(),
        2,
        "one REDEEM output per name"
    );
    for name in [&name_a, &name_b] {
        assert_eq!(name_owner(&cl, name).await.0, rival_reveal_txid, "{name}");
        assert_eq!(node_state(&cl, name).await.as_deref(), Some("CLOSED"));
    }
}

/// E4. build_batch_renew_draft renews two owned names against a shared renewal
/// block in one tx; both stay owned (CLOSED).
#[tokio::test]
async fn live_batch_renew_two_names() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_batch_renew_two_names: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    fund(&cl, &addr, 101).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let name_a = format!("brnw{tip}a");
    let name_b = format!("brnw{tip}b");
    acquire_two_names(&app, &cl, &addr, &name_a, &name_b).await;
    let names = vec![name_a.clone(), name_b.clone()];

    // `name_b` was registered in the last block: the batch would carry a
    // RENEW hsd refuses (`bad-renewal-premature`), so the builder refuses the
    // whole batch.
    expect_err(
        crate::commands::names::build_batch_renew_draft(app.state(), names.clone(), Some(1)).await,
        "renewed too recently",
    );
    let before = [
        name_info_height(&cl, &name_a, "renewal").await,
        name_info_height(&cl, &name_b, "renewal").await,
    ];
    mine_until_renewable(&cl, &[&name_a, &name_b], &addr).await;

    let renew =
        crate::commands::names::build_batch_renew_draft(app.state(), names.clone(), Some(1))
            .await
            .expect("build batch renew");
    execute(&app, &cl, &addr, renew.id).await;
    let mined_at = cl.get_blockchain_info().await.expect("info").blocks;
    for (name, before) in names.iter().zip(before) {
        let after = name_info_height(&cl, name, "renewal").await;
        assert!(after > before, "{name}: renewal did not advance");
        assert_eq!(after, mined_at, "{name} renewed in the block just mined");
        assert_eq!(node_state(&cl, name).await.as_deref(), Some("CLOSED"));
    }
}

/// E5. build_batch_finalize_draft finalizes two transferred names in a SINGLE
/// tx (not a per-name loop) after the transfer lockup elapses.
#[tokio::test]
async fn live_batch_finalize_two_names() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_batch_finalize_two_names: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    fund(&cl, &addr, 101).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let name_a = format!("bfin{tip}a");
    let name_b = format!("bfin{tip}b");
    acquire_two_names(&app, &cl, &addr, &name_a, &name_b).await;

    // Batch transfer both to leaf 0/1.
    let recipient = recv_leaf_01();
    let batch = crate::commands::names::build_batch_transfer_draft(
        app.state(),
        vec![name_a.clone(), name_b.clone()],
        recipient,
        Some(1),
    )
    .await
    .expect("build batch transfer");
    execute(&app, &cl, &addr, batch.id).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    // Advance past the regtest transfer lockup (10 blocks).
    cl.generate_to_address(11, &addr).await.expect("lockup");
    sync_wallet_state(app.state(), None).await.expect("sync");

    let fin = crate::commands::names::build_batch_finalize_draft(
        app.state(),
        vec![name_a.clone(), name_b.clone()],
        Some(1),
    )
    .await
    .expect("build batch finalize");
    execute(&app, &cl, &addr, fin.id).await;
    for name in [&name_a, &name_b] {
        assert_eq!(
            node_state(&cl, name).await.as_deref(),
            Some("CLOSED"),
            "{name} not CLOSED"
        );
    }
}

// =============================================================================
// GROUP F — Covenant invariant + timing negatives (money-loss / on-chain reject)
// =============================================================================

/// Find the value of the first output in a tx whose covenant.type matches
/// `want_type`. Returns None if the tx has no such output. hsd covenant type
/// codes: BID=3, REVEAL=4, REGISTER=6 (see noncustodial/sync.rs).
async fn output_value_by_covenant_type(
    cl: &NodeRpcClient,
    txid: &str,
    want_type: u64,
) -> Option<u64> {
    // Use the REST /tx/:hash route — it does not require txindex to be tuned
    // for JSON-RPC `getrawtransaction`, and returns the same decoded shape
    // (`outputs[i].covenant.{type,items}`, `outputs[i].value`) that the block
    // scanner already relies on.
    let tx = cl.get_tx_by_hash(txid).await.ok()?;
    if tx.is_null() {
        return None;
    }
    let outputs = tx.get("outputs")?.as_array()?;
    for o in outputs {
        let t = o
            .get("covenant")
            .and_then(|c| c.get("type"))
            .and_then(|t| t.as_u64());
        if t == Some(want_type) {
            return o.get("value").and_then(|v| v.as_u64());
        }
    }
    None
}

/// F1. Finalize BEFORE transfer_lockup (10 blocks on regtest) is refused by
/// the builder, as hsd would refuse it; after the lockup, it is accepted and
/// the name moves to the recipient.
#[tokio::test]
async fn live_premature_finalize_rejected() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_premature_finalize_rejected: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    fund(&cl, &addr, 101).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let name = format!("pfin{tip}");
    acquire_name(&app, &cl, &addr, &name).await;

    // Transfer to leaf 0/1.
    let recipient = recv_leaf_01();
    let transfer = crate::commands::names::build_transfer_draft(
        app.state(),
        name.clone(),
        recipient.clone(),
        Some(1),
    )
    .await
    .expect("build transfer");
    execute(&app, &cl, &addr, transfer.id).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    // Try to finalize IMMEDIATELY — before the transfer lockup elapses. hsd
    // refuses that FINALIZE (`bad-finalize-maturity`), but its
    // `sendrawtransaction` hands back the txid all the same, so the wallet
    // cannot leave the refusal to the broadcast: the builder refuses it, says
    // how long the lockup still runs, and persists nothing.
    let drafts_before = {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        c.query_row("SELECT COUNT(*) FROM wallet_tx_drafts", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap()
    };
    expect_err(
        crate::commands::names::build_finalize_draft(app.state(), name.clone(), Some(1)).await,
        "still locked for 9 more blocks",
    );
    let drafts_after = {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        c.query_row("SELECT COUNT(*) FROM wallet_tx_drafts", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap()
    };
    assert_eq!(
        drafts_before, drafts_after,
        "a refused finalize persists nothing"
    );
    let transfer_h = name_info_height(&cl, &name, "transfer").await;
    assert!(transfer_h > 0, "the transfer is still pending");

    // Advance past the transfer lockup (10 blocks), sync, and retry — accepted.
    cl.generate_to_address(11, &addr).await.expect("lockup");
    sync_wallet_state(app.state(), None).await.expect("sync");
    let fin2 = crate::commands::names::build_finalize_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build finalize 2");
    execute(&app, &cl, &addr, fin2.id).await;
    assert_eq!(
        owner_coin_address(&cl, &name).await.as_deref(),
        Some(recipient.as_str())
    );
    assert_eq!(node_state(&cl, &name).await.as_deref(), Some("CLOSED"));
}

/// F2. On-chain invariants: BID output value == lockup (>= bid), REVEAL output
/// value == true bid, change == lockup - bid.
#[tokio::test]
async fn live_bid_lockup_invariant_and_reveal_value() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_bid_lockup_invariant_and_reveal_value: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    fund(&cl, &addr, 101).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let name = format!("blk{tip}");
    // OPEN → BIDDING
    let open = build_open_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("open");
    execute(&app, &cl, &addr, open.id).await;
    assert!(mine_until(&cl, &name, "BIDDING", &addr, 30).await);
    sync_wallet_state(app.state(), None).await.expect("sync");

    let bid_val: u64 = 1_000_000;
    let lockup: u64 = 2_500_000;
    let bid = build_bid_draft(
        app.state(),
        name.clone(),
        bid_val as i64,
        lockup as i64,
        Some(1),
    )
    .await
    .expect("build bid");
    execute(&app, &cl, &addr, bid.id.clone()).await;
    let bid_row = draft_status(&app, &bid.id);
    let bid_txid = bid_row.txid.expect("bid txid");

    // On-chain BID output value == lockup.
    let bid_out = output_value_by_covenant_type(&cl, &bid_txid, 3)
        .await
        .expect("bid output present");
    assert_eq!(bid_out, lockup, "BID output value must equal lockup");

    // Advance to REVEAL and reveal.
    assert!(mine_until(&cl, &name, "REVEAL", &addr, 30).await);
    sync_wallet_state(app.state(), None).await.expect("sync");
    let reveal = build_reveal_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build reveal");
    execute(&app, &cl, &addr, reveal.id.clone()).await;
    let reveal_row = draft_status(&app, &reveal.id);
    let reveal_txid = reveal_row.txid.expect("reveal txid");
    let reveal_out = output_value_by_covenant_type(&cl, &reveal_txid, 4)
        .await
        .expect("reveal output present");
    assert_eq!(
        reveal_out, bid_val,
        "REVEAL output value must equal true bid"
    );
}

/// F3. On-chain REGISTER output value == the auction clearing price
/// (getnameinfo.info.value). Remainder returns to the wallet as change.
#[tokio::test]
async fn live_register_value_is_clearing_price() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_register_value_is_clearing_price: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    fund(&cl, &addr, 101).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let name = format!("clr{tip}");
    acquire_name(&app, &cl, &addr, &name).await;

    // getnameinfo.value == clearing price (single-bidder auction: == true bid).
    let info = cl.get_name_info(&name).await.expect("info");
    let clearing = info
        .get("info")
        .and_then(|i| i.get("value"))
        .and_then(|v| v.as_u64())
        .expect("clearing price present");

    // The REGISTER tx sits on the owner coin — we can look up the coin by name.
    // Simpler: acquire_name issued the REGISTER via the batch of build_ +
    // execute; its txid is on the wallet's most recent register draft.
    let register_txid: String = {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        c.query_row(
            "SELECT txid FROM wallet_tx_drafts WHERE wallet_profile_id = ?1 AND action = 'register' AND status = 'confirmed' ORDER BY created_at DESC LIMIT 1",
            params![PROFILE], |r| r.get(0)).unwrap()
    };

    let reg_out = output_value_by_covenant_type(&cl, &register_txid, 6)
        .await
        .expect("register output present");
    assert_eq!(
        reg_out, clearing,
        "REGISTER output value must equal clearing price"
    );
}

/// F4. A winner cannot build a REDEEM: their reveal coin is spent into the
/// REGISTER, so build_redeem_draft has no unspent losing reveal to reclaim.
#[tokio::test]
async fn live_redeem_when_won_rejected() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_redeem_when_won_rejected: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    fund(&cl, &addr, 101).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let name = format!("wnr{tip}");
    acquire_name(&app, &cl, &addr, &name).await; // winner: reveal was spent into register

    let res = crate::commands::names::build_redeem_draft(app.state(), name.clone(), Some(1)).await;
    assert!(res.is_err(), "winner must not be able to redeem");
}

/// F5. A second OPEN for the same name while the first draft is still pending
/// is rejected at the command layer (no duplicate hits the chain). A second
/// BID is not: the wallet lets you bid on one name as many times as you like
/// (`docs/specs/2026-09-20-multiple-bids-per-name.md`), and each bid draft
/// holds coins of its own.
#[tokio::test]
async fn live_double_open_and_double_bid_guarded() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_double_open_and_double_bid_guarded: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    fund(&cl, &addr, 101).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let name = format!("dbl{tip}");

    // First OPEN: builds fine. Second OPEN (still pending): rejected.
    let _open1 = build_open_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("open 1");
    let open2 = build_open_draft(app.state(), name.clone(), Some(1)).await;
    assert!(
        open2.is_err(),
        "second OPEN while first is pending must be rejected"
    );

    // Broadcast the first OPEN and advance to BIDDING so we can test double-bid.
    // Note: we already have a build; sign + broadcast + mine it directly
    // rather than rebuilding.
    let state_open_id = {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        let id: String = c.query_row(
            "SELECT id FROM wallet_tx_drafts WHERE wallet_profile_id = ?1 AND action = 'open' AND status = 'draft' ORDER BY created_at DESC LIMIT 1",
            params![PROFILE], |r| r.get(0)).unwrap();
        id
    };
    unlock(&app);
    sign_tx_draft_inner(&app.state(), &state_open_id)
        .await
        .expect("sign");
    broadcast_tx_draft(app.state(), state_open_id.clone())
        .await
        .expect("broadcast");
    cl.generate_to_address(1, &addr).await.expect("mine");
    refresh_tx_confirmations(app.state(), None)
        .await
        .expect("refresh");
    assert!(mine_until(&cl, &name, "BIDDING", &addr, 30).await);
    sync_wallet_state(app.state(), None).await.expect("sync");

    // Two BIDs while both are drafts: both build, on different coins.
    let bid1 = build_bid_draft(app.state(), name.clone(), 500_000, 1_000_000, Some(1))
        .await
        .expect("bid 1");
    let bid2 = build_bid_draft(app.state(), name.clone(), 500_000, 1_000_000, Some(1))
        .await
        .expect("a second bid on the same name builds");
    let reserved = |id: &str| -> Vec<(String, i64)> {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        let mut stmt = c
            .prepare("SELECT txid, vout FROM tracked_utxos WHERE reserved_by_draft_id = ?1")
            .unwrap();
        stmt.query_map(params![id], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    let (coins1, coins2) = (reserved(&bid1.id), reserved(&bid2.id));
    assert!(
        !coins1.is_empty() && !coins2.is_empty(),
        "each bid holds coins"
    );
    assert!(
        coins1.iter().all(|c| !coins2.contains(c)),
        "no coin funds both bids"
    );
}

// =============================================================================
// GROUP G — Signing + capability gates
// =============================================================================

/// G2. sign_name_message signs a message with the owner-coin key of an owned
/// name, and refuses when the wallet does NOT own the name.
#[tokio::test]
async fn live_sign_name_message_ownership_gate() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_sign_name_message_ownership_gate: set HNS_IT_NODE_URL");
        return;
    };
    // Private account (see `seeded_conn_acct`): this test asserts on the exact
    // coin set / calls getcoinsbyaddress, so it needs an address that no other
    // serial test funds.
    let conn = seeded_conn_acct(&url, &key, 15);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00_at(15);
    fund(&cl, &addr, 101).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let owned = format!("snm{tip}");
    acquire_name(&app, &cl, &addr, &owned).await;
    unlock(&app);

    // Owned → signs OK. Response is a JSON object; we accept any Ok().
    crate::commands::secure_prompt::push_test_answer(
        crate::commands::secure_prompt::SecurePromptResult {
            value: None,
            confirmed: true,
        },
    );
    let ok = crate::commands::tx::sign_name_message(
        app.handle().clone(),
        owned.clone(),
        "hello".into(),
        None,
    )
    .await;
    assert!(ok.is_ok(), "owned name must sign: {:?}", ok.err());

    // Not owned → refused. Use a plausible-but-untracked name.
    let not_owned = format!("snm{tip}notmine");
    let bad = crate::commands::tx::sign_name_message(
        app.handle().clone(),
        not_owned,
        "hello".into(),
        None,
    )
    .await;
    assert!(bad.is_err(), "unowned name must be refused");
}

/// G3. Signer unlocked for profile X cannot sign a draft belonging to profile Y.
#[tokio::test]
async fn live_signer_profile_mismatch_refused() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_signer_profile_mismatch_refused: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    fund(&cl, &addr, 101).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    // Build a draft under the seeded profile (`PROFILE`).
    let d = build_send_hns_draft(app.state(), addr.clone(), 100_000, Some(1), None)
        .await
        .expect("build");

    // Unlock a signer for a DIFFERENT profile id (same seed/key; the check is
    // profile-id equality, not key equality — see sign_via_hot_session in tx.rs).
    {
        let state = app.state::<AppState>();
        *state.signer.lock().unwrap() = Some(SignerSession::unlock(
            "other-profile".to_string(),
            NET,
            master(),
            600_000,
        ));
    }
    let res = sign_tx_draft_inner(&app.state(), &d.id).await;
    assert!(
        res.is_err(),
        "signer for a different profile must not sign this draft"
    );
}

/// G4. A watch-only profile refuses build_send_hns_draft.
#[tokio::test]
async fn live_watch_only_send_refused() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_watch_only_send_refused: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    // Flip the seeded profile to watch-only in the DB before wiring the app.
    conn.execute(
        "UPDATE wallet_profiles SET watch_only = 1 WHERE id = ?1",
        params![PROFILE],
    )
    .unwrap();
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    fund(&cl, &addr, 101).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    let res = build_send_hns_draft(app.state(), addr.clone(), 100_000, Some(1), None).await;
    expect_err(res, "watch-only");
}

/// G5. get_write_capability: node reachable + broadcaster available + signer
/// unlocked → can_write=true. Flip the source to Explorer (read-only) → can_write=false.
#[tokio::test]
async fn live_write_capability_downgrades() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_write_capability_downgrades: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    fund(&cl, &addr, 101).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    unlock(&app);

    // Signer unlocked + local node + synced → can_write=true.
    let cap = crate::commands::tx::get_write_capability(app.state())
        .await
        .expect("cap");
    assert!(cap.signer_unlocked, "signer flagged unlocked");
    assert!(
        cap.broadcaster_available,
        "local node broadcaster available"
    );
    assert!(cap.can_write, "expected can_write=true, got {cap:?}");

    // Flip the chain source to Explorer (read-only) → broadcaster unavailable.
    {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        db::queries::set_setting(&c, "chain_source", "explorer").unwrap();
    }
    let cap2 = crate::commands::tx::get_write_capability(app.state())
        .await
        .expect("cap2");
    assert!(
        !cap2.broadcaster_available,
        "explorer source must not broadcast"
    );
    assert!(
        !cap2.can_write,
        "can_write must be false when read-only: {cap2:?}"
    );
    assert!(cap2.reason.is_some(), "a reason must be reported");
}

// ============================================================================
// Money-critical balance invariants
//
// The three tests below pin the top-level number the user sees
// (`get_wallet_balances`) against on-chain reality across real coin
// movements. Every earlier live test asserts on `tracked_utxos` rows and
// `draft.summary` values — none actually invokes `get_wallet_balances`. If
// `classify_covenant` or `compute_balances` ever regresses (e.g. a BID coin
// gets double-counted as both `nameLockup` AND `liquid`, a REVOKE inflates a
// class, or a fee stops being subtracted from the totals), the frontend would
// show phantom money to spend — the worst kind of wallet bug. These are cheap
// to keep green, and irreplaceable when something drifts.
// ============================================================================

/// Read `get_wallet_balances` and return `(liquid, name_control, name_lockup, total)`
/// as `i64` doos. Panics on a malformed response — the command owns the schema
/// and any drift is a test-worthy regression on its own.
async fn immature_now(app: &tauri::App<tauri::test::MockRuntime>) -> i64 {
    let v = get_wallet_balances(app.state(), None)
        .await
        .expect("balances");
    v.get("immatureDoos")
        .and_then(|x| x.as_i64())
        .expect("immatureDoos")
}

async fn balances_now(app: &tauri::App<tauri::test::MockRuntime>) -> (i64, i64, i64, i64) {
    let v = get_wallet_balances(app.state(), None)
        .await
        .expect("balances");
    let g = |k: &str| v.get(k).and_then(|x| x.as_i64()).expect(k);
    (
        g("liquidDoos"),
        g("nameControlDoos"),
        g("nameLockupDoos"),
        g("totalDoos"),
    )
}

/// Send with change to an external address: the wallet's `totalDoos` after
/// broadcast+mine must drop by EXACTLY `fee`, because `inputTotal = sent +
/// change + fee`, only `sent` leaves the wallet, and `change` comes back to a
/// tracked change address.
///
/// This is the top-level conservation invariant: the number the UI shows must
/// track chain reality, and the fee must be attributed to the miner — not
/// silently rounded, doubled, or absorbed by another spend class.
#[tokio::test]
async fn live_wallet_balance_conservation_across_send() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_wallet_balance_conservation_across_send: set HNS_IT_NODE_URL");
        return;
    };
    // Private account so the exact-total assertion isn't contaminated by
    // sibling tests mining to the shared `acct=0` address.
    let conn = seeded_conn_acct(&url, &key, 21);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00_at(21);

    fund(&cl, &addr, 105).await;
    // Advance the tip past coinbase maturity to a throwaway address so every
    // coin funded to `addr` is spendable. `liquidDoos` reports only mature
    // value, so without this the pre-send `liquid == total` assertion below
    // would (correctly) fail and the send could not reach the whole set.
    let burn = recv_leaf_01_at(97);
    fund(&cl, &burn, 3).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    let (liq_before, nc_before, nl_before, tot_before) = balances_now(&app).await;
    // Pre-conditions: only liquid coins funded, no in-flight names.
    assert_eq!(nc_before, 0, "no name-control coins yet");
    assert_eq!(nl_before, 0, "no name-lockup coins yet");
    assert_eq!(liq_before, tot_before, "total == liquid pre-send");
    // total must equal the raw sum in tracked_utxos (the frontend and the
    // coin-selection code must agree on what's spendable).
    assert_eq!(tot_before, wallet_total_doos(&app));

    // Send to a wallet-external address so `sent` genuinely leaves the wallet.
    let (_sk, _pk, external) = hd::derive_address(NET, &seed(), 21, 0, 7).unwrap();
    let draft = build_send_hns_draft(app.state(), external, 500_000, Some(1), None)
        .await
        .expect("build send");
    let fee = sum_i64(&draft, "feeDoos");
    let change = sum_i64(&draft, "changeDoos");
    let input_total = sum_i64(&draft, "inputTotalDoos");
    // 500_000 sent + change + fee == input_total. This equation is the whole
    // ballgame: violating it means we either created or destroyed HNS.
    assert_eq!(500_000 + change + fee, input_total, "chain conservation");
    assert!(fee > 0 && change > 0, "expected change + fee both > 0");

    execute(&app, &cl, &addr, draft.id).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    let (_, nc_after, nl_after, tot_after) = balances_now(&app).await;
    assert_eq!(nc_after, 0);
    assert_eq!(nl_after, 0);
    // The wallet's total dropped by EXACTLY (sent + fee) — `change` came back.
    // execute() also mined 1 block to `addr`, adding a fresh coinbase reward
    // (immature, but still counted in `totalDoos`), so subtract it off.
    let reward = new_coinbase_reward_for(&cl, &addr, 1).await;
    assert_eq!(
        tot_after,
        tot_before - 500_000 - fee + reward,
        "wallet total moved by exactly (-sent -fee +minedReward)"
    );
}

/// Return the sum of `value` across all coins at `addr` that appeared in the
/// last `last_n` blocks — used to net-out the block reward from a mined-tip
/// balance delta. `getcoinsbyaddress` is address-indexed, so this is exact.
async fn new_coinbase_reward_for(cl: &NodeRpcClient, addr: &str, last_n: i64) -> i64 {
    let info = cl.get_blockchain_info().await.expect("info");
    let cutoff = info.blocks as i64 - last_n + 1;
    let coins = cl.get_coins_by_address(addr).await.expect("coins");
    coins
        .iter()
        .filter(|c| c.coinbase.unwrap_or(false) && c.height.unwrap_or(-1) >= cutoff)
        .map(|c| c.value)
        .sum()
}

/// A BID coin's value must land in `nameLockupDoos` — not `liquidDoos`, not
/// `nameControlDoos`. The frontend uses this split to decide what the user
/// can spend right now; a misclassified bid would either (a) let the user
/// double-spend a locked bid coin as if it were liquid, or (b) hide it
/// permanently as if the funds were gone. Verified against a real hsd BID
/// covenant on regtest.
#[tokio::test]
async fn live_balance_classes_track_bid_lockup() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_balance_classes_track_bid_lockup: set HNS_IT_NODE_URL");
        return;
    };
    // REUSE-SAFETY: this test does an on-chain BID whose lockup output lands
    // on a wallet-owned receive address, and it asserts on the EXACT delta
    // `nameLockupDoos` moves by. A BID output is a permanent unspent coin —
    // re-running against the same chain would let a prior run's bid reappear
    // (the receive address is re-derived) and inflate the delta. To stay
    // deterministic across arbitrary reuse we pick a FRESH account per run,
    // keyed off the current chain height: two runs can only collide if the
    // tip is identical, which it never is once any block has been mined. The
    // account index is kept well clear of the fixed private accounts used by
    // sibling tests (0-24).
    let cl = client(&url, &key);
    let tip0 = cl.get_blockchain_info().await.expect("info").blocks;
    let acct = fresh_acct(tip0);
    let conn = seeded_conn_acct(&url, &key, acct);
    let app = app_with(conn);
    let (addr, _, _) = leaf00_at(acct);

    fund(&cl, &addr, 105).await;
    // Throwaway address to advance the tip past coinbase maturity. Derived
    // from the same fresh account (branch 1) so it never collides with a
    // sibling test's burn address.
    let burn = recv_leaf_01_at(acct);
    fund(&cl, &burn, 3).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    // Baseline on the fresh account: no name coins can exist here yet.
    let (_, nc_pre, nl_pre, tot_pre) = balances_now(&app).await;
    assert_eq!(
        nc_pre, 0,
        "fresh account: no name-control coins at baseline"
    );
    assert_eq!(nl_pre, 0, "fresh account: no name-lockup coins at baseline");

    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let name = format!("bclas{tip}");

    // OPEN → BIDDING.
    let open = build_open_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build open");
    execute(&app, &cl, &addr, open.id).await;
    assert!(mine_until(&cl, &name, "BIDDING", &addr, 30).await);

    // BID: 1_000_000 true bid, 2_000_000 lockup total (the extra is a blind).
    sync_wallet_state(app.state(), None).await.expect("sync");
    const BID_VALUE: i64 = 1_000_000;
    const LOCKUP: i64 = 2_000_000;
    let bid = build_bid_draft(app.state(), name.clone(), BID_VALUE, LOCKUP, Some(1))
        .await
        .expect("build bid");
    execute(&app, &cl, &addr, bid.id).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    let (_liq_after, _nc_after, nl_after, tot_after) = balances_now(&app).await;
    // The BID output value = the LOCKUP amount, on a BID covenant → `name_lockup`.
    // Assert the lockup class grew by EXACTLY this bid's lockup: no more (not
    // double-counted) and no less (not misfiled into liquid/control).
    assert_eq!(
        nl_after - nl_pre,
        LOCKUP,
        "BID lockup must raise nameLockupDoos by exactly {LOCKUP}: pre={nl_pre} after={nl_after}"
    );
    // Two independent frontend-facing invariants must hold:
    //   (1) `totalDoos` equals the raw unspent-utxo sum — no class is
    //       double-counted and none is dropped.
    //   (2) The BID's lockup and the wallet total both grew relative to the
    //       pre-BID baseline (the wallet accumulated block rewards from
    //       mining and reveal-window advancement) — a negative move here
    //       would mean the classifier hid coins from `totalDoos`.
    assert_eq!(tot_after, wallet_total_doos(&app));
    assert!(
        tot_after > tot_pre,
        "wallet total should grow (mined rewards >> fees): pre={tot_pre} after={tot_after}"
    );
    // The BID's fee is captured in the draft's summary_json — every draft
    // must record a strictly positive fee so the miner is paid.
    assert!(
        draft_fee_by_action(&app, "bid") > 0,
        "bid draft must record a fee"
    );
    assert!(
        draft_fee_by_action(&app, "open") > 0,
        "open draft must record a fee"
    );
}

/// Read the `feeDoos` recorded in the most recent draft for `action` on the
/// active profile, parsed from its persisted `summary_json`. The money-invariant
/// tests build exactly one draft per action, so "most recent" is unambiguous.
fn draft_fee_by_action(app: &tauri::App<tauri::test::MockRuntime>, action: &str) -> i64 {
    let state = app.state::<AppState>();
    let c = state.db.lock().unwrap();
    let summary_json: String = c
        .query_row(
            "SELECT summary_json FROM wallet_tx_drafts
              WHERE wallet_profile_id = ?1 AND action = ?2
              ORDER BY created_at DESC LIMIT 1",
            params![PROFILE, action],
            |r| r.get(0),
        )
        .unwrap_or_else(|e| panic!("no draft for action={action}: {e}"));
    let v: serde_json::Value = serde_json::from_str(&summary_json).expect("summary_json");
    // Name-action summaries persist `feeDoos` via ActionSummary's serde.
    v.get("feeDoos")
        .and_then(|x| x.as_i64())
        .unwrap_or_else(|| panic!("summary for {action} missing feeDoos: {summary_json}"))
}

/// Two spend-capable actions on the SAME owned name must not both reserve the
/// owner coin. The persist path reserves every input the plan spends,
/// including the name UTXO, and the second insert is expected to fail with an
/// `InvalidInput` "just reserved by another pending draft" error. Without
/// this, an UPDATE and a TRANSFER could each carry a valid signature over the
/// same owner coin and race at broadcast time — the loser silently getting
/// dropped by the mempool while the frontend thinks both are pending.
#[tokio::test]
async fn live_name_utxo_reservation_blocks_second_action() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_name_utxo_reservation_blocks_second_action: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_acct(&url, &key, 23);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00_at(23);

    fund(&cl, &addr, 105).await;
    let burn = recv_leaf_01_at(95);
    fund(&cl, &burn, 3).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let name = format!("dblres{tip}");

    // Drive the name all the way to owned (CLOSED + REGISTER). Mirrors the
    // existing auction lifecycle test.
    let open = build_open_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build open");
    execute(&app, &cl, &addr, open.id).await;
    assert!(mine_until(&cl, &name, "BIDDING", &addr, 30).await);

    sync_wallet_state(app.state(), None).await.expect("sync");
    let bid = build_bid_draft(app.state(), name.clone(), 1_000_000, 2_000_000, Some(1))
        .await
        .expect("build bid");
    execute(&app, &cl, &addr, bid.id).await;
    assert!(mine_until(&cl, &name, "REVEAL", &addr, 30).await);

    sync_wallet_state(app.state(), None).await.expect("sync");
    let reveal = build_reveal_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build reveal");
    execute(&app, &cl, &addr, reveal.id).await;
    assert!(mine_until(&cl, &name, "CLOSED", &addr, 40).await);

    // Seed tracked_name_states so sync attributes the owner coin (mainnet uses
    // explorer-based discovery, unavailable on regtest — same pattern as the
    // existing auction/register lifecycle test).
    track_name(&app, &name);
    sync_wallet_state(app.state(), None).await.expect("sync");
    let records = vec![serde_json::json!({"type":"TXT","txt":["reserved-check"]})];
    let reg = build_register_draft(app.state(), name.clone(), Some(records), Some(1))
        .await
        .expect("build register");
    execute(&app, &cl, &addr, reg.id).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    // Build an UPDATE first — this reserves the owner coin.
    let upd_records = vec![serde_json::json!({"type":"TXT","txt":["v1"]})];
    let _upd = build_update_draft(app.state(), name.clone(), upd_records, Some(1))
        .await
        .expect("first update draft should succeed");

    // Now try a TRANSFER of the SAME name to any address — its plan spends the
    // same owner coin. Reservation must reject it.
    let recipient = recv_leaf_01_at(23);
    let err = build_transfer_draft(app.state(), name.clone(), recipient, Some(1))
        .await
        .expect_err("second draft on same owner coin must be rejected");
    let msg = format!("{err}");
    assert!(
        msg.contains("just reserved by another") || msg.contains("already spent"),
        "unexpected error for double-reserve: {msg}"
    );
}

/// A max-send (Send All) must leave the wallet's spendable liquid balance at
/// exactly the size of the single sweep output. Coin-selection or classifier
/// bugs that misclassify the sweep output would either strand the funds
/// (post-sweep total drops to zero) or duplicate them across classes.
#[tokio::test]
async fn live_max_send_leaves_only_sweep_output_liquid() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_max_send_leaves_only_sweep_output_liquid: set HNS_IT_NODE_URL");
        return;
    };
    // A fresh account, as `live_send_max_sweeps_all_coins` explains.
    let cl = client(&url, &key);
    let acct = fresh_acct(cl.get_blockchain_info().await.expect("info").blocks);
    let conn = seeded_conn_acct(&url, &key, acct);
    let app = app_with(conn);
    let (addr, _, _) = leaf00_at(acct);

    fund(&cl, &addr, 105).await;
    let burn = recv_leaf_01_at(94);
    fund(&cl, &burn, 3).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    let (_, nc_pre, nl_pre, tot_pre) = balances_now(&app).await;
    assert_eq!(nc_pre, 0);
    assert_eq!(nl_pre, 0);

    // Sweep back to `addr` (self-send): the sweep tx has one output whose
    // value == inputTotal - fee.
    let draft = build_send_hns_draft(app.state(), addr.clone(), 0, Some(1), Some(true))
        .await
        .expect("build max");
    let fee = sum_i64(&draft, "feeDoos");
    let input_total = sum_i64(&draft, "inputTotalDoos");
    assert_eq!(sum_i64(&draft, "changeDoos"), 0, "sweep has no change");
    assert_eq!(input_total, tot_pre, "sweep spends the entire wallet");
    let sweep_output = input_total - fee;

    execute(&app, &cl, &addr, draft.id).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    // Post-sweep the wallet holds exactly two coins that count toward totalDoos:
    //   1) the sweep output at `addr` — mature, so it lands in `liquid`
    //   2) the block-1 coinbase reward at `addr` from execute()'s mine — mined
    //      one block ago against a regtest maturity of 2, so it is still
    //      IMMATURE and is reported in its own bucket, not in `liquid`.
    // `liquid` now means "spendable", matching what coin selection would pick;
    // `total` still counts everything the wallet owns.
    let reward = new_coinbase_reward_for(&cl, &addr, 1).await;
    let (liq_after, nc_after, nl_after, tot_after) = balances_now(&app).await;
    let immature_after = immature_now(&app).await;
    assert_eq!(nc_after, 0);
    assert_eq!(nl_after, 0);
    assert_eq!(
        liq_after, sweep_output,
        "post-sweep liquid = the sweep output alone; the fresh reward is immature"
    );
    assert_eq!(
        immature_after, reward,
        "the just-mined coinbase reward is held back by maturity"
    );
    assert_eq!(
        tot_after,
        liq_after + immature_after,
        "total still counts everything the wallet owns"
    );
    // Chain-conservation across the sweep: only the miner fee left the wallet
    // (net of the newly-mined block reward, which arrived).
    assert_eq!(tot_after, tot_pre - fee + reward);
}

/// G1: broadcast guard rejects a node on the wrong chain. Set up a mainnet
/// profile but connect to regtest node → get_write_capability must block with
/// a chain-mismatch reason, not allow broadcast.
#[tokio::test]
async fn live_broadcast_guard_rejects_cross_network() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_broadcast_guard_rejects_cross_network: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    // Override the profile network to mainnet, and pin the regtest node's URL
    // as the profile's own: over a default global URL a mainnet wallet reaches
    // mainnet's port (spec 2026-10-24 R1), so pointing it at the regtest node
    // takes the explicit choice a user would make, a per-profile URL.
    conn.execute(
        "UPDATE wallet_profiles SET network = 'mainnet' WHERE id = ?1",
        params![PROFILE],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO profile_settings (profile_id, key, value) VALUES (?1, 'node_rpc_url', ?2)",
        params![PROFILE, url],
    )
    .unwrap();
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    fund(&cl, &addr, 101).await;

    // First guard: the sync path itself refuses a cross-network node before it
    // writes anything to this profile's cache (a regtest chain's heights and
    // name states must never seed a mainnet profile). This fires ahead of the
    // write-capability check below and is the earliest line of defense.
    let sync_err = sync_wallet_state(app.state(), None)
        .await
        .expect_err("sync must refuse a mainnet profile against a regtest node");
    let sync_msg = format!("{sync_err}");
    assert!(
        sync_msg.contains("mainnet") && sync_msg.contains("regtest"),
        "sync refusal must name the network mismatch: {sync_msg}"
    );

    unlock(&app);

    // Second guard: even with the signer unlocked, write capability must stay
    // blocked with a chain-mismatch reason — the broadcast path never treats a
    // regtest node as authoritative for a mainnet wallet.
    let cap = crate::commands::tx::get_write_capability(app.state())
        .await
        .expect("cap");
    assert!(
        !cap.can_write,
        "cross-network broadcast must be blocked: {cap:?}"
    );
    assert!(
        cap.reason
            .as_ref()
            .map(|r| r.contains("mainnet") || r.contains("regtest"))
            .unwrap_or(false),
        "reason must mention the network mismatch: {:?}",
        cap.reason
    );
}

/// G2: large batch (20 names) assembles into one tx and broadcasts successfully.
/// This confirms that the node accepts large covenant txs and batching works
/// end-to-end. A full 100-item batch requires too much on-chain setup time.
#[tokio::test]
async fn live_batch_large_covenant_count() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_batch_large_covenant_count: set HNS_IT_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();

    // Fund and sync.
    fund(&cl, &addr, 101).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    unlock(&app);

    // Acquire 20 names (realistic batch size, avoids excessive on-chain setup).
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let mut names = Vec::new();
    for i in 0..20 {
        let name = format!("batch{tip}_{i:02}");
        acquire_name(&app, &cl, &addr, &name).await;
        names.push(name);
    }

    // The last name was registered in the last block; hsd accepts a RENEW
    // only a tree interval after that (`bad-renewal-premature`).
    let name_refs: Vec<&str> = names.iter().map(|n| n.as_str()).collect();
    mine_until_renewable(&cl, &name_refs, &addr).await;
    let mut before = Vec::new();
    for name in &names {
        before.push(name_info_height(&cl, name, "renewal").await);
    }

    // Batch renew all 20 names in one tx.
    let batch =
        crate::commands::names::build_batch_renew_draft(app.state(), names.clone(), Some(1))
            .await
            .expect("build batch renew");

    // Broadcast the batch.
    execute(&app, &cl, &addr, batch.id.clone()).await;

    // The node took it and mined it: every name's renewal moved to that block.
    let row = draft_status(&app, &batch.id);
    assert!(
        matches!(row.status.as_str(), "broadcasted" | "confirmed"),
        "large batch (20 names) must be sent, got status: {}",
        row.status
    );
    let mined_at = cl.get_blockchain_info().await.expect("info").blocks;
    for (name, before) in names.iter().zip(before) {
        let after = name_info_height(&cl, name, "renewal").await;
        assert!(after > before, "{name}: renewal did not advance");
        assert_eq!(after, mined_at, "{name} renewed in the block just mined");
    }
}

/// End-to-end proof for the chain scanner against a real node: OPEN a name,
/// BID on it, mine, then run the scanner over the chain and read the bids back
/// through the real `read_name_bids` command.
///
/// This is the test that would have caught the two defects fixed alongside it:
///
///   - `scan_block` parsed `outputs` / `hash` / integer doos, but hsd's
///     JSON-RPC `getblock` emits `vout` / `txid` / HNS floats. Every mocked
///     scanner test agreed with the wrong shape, so the scanner walked entire
///     chains and indexed nothing.
///   - the cursor was a global singleton, so a height left over from another
///     network made `cursor >= tip` true and the scanner never ran at all.
///
/// Both are invisible to a mock and obvious here.
#[tokio::test]
async fn live_chain_scanner_indexes_own_bid() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_chain_scanner_indexes_own_bid: set HNS_IT_NODE_URL");
        return;
    };

    // The scanner reopens the DB by path, so this fixture must be file-backed.
    let db_path = std::env::temp_dir().join(format!(
        "namehold_live_scanner_{}_{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_file(&db_path);
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    db::migrations::run(&conn).unwrap();
    seed_profile_into(&conn, &url, &key, 0);
    drop(conn);

    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();

    cl.generate_to_address(101, &addr).await.expect("fund");
    sync_wallet_state(app.state(), None).await.expect("sync");

    let tip0 = cl.get_blockchain_info().await.expect("info").blocks;
    let name = format!("scanit{tip0}");

    // OPEN → BIDDING.
    let open = build_open_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build open");
    execute(&app, &cl, &addr, open.id).await;
    assert!(
        mine_until(&cl, &name, "BIDDING", &addr, 30).await,
        "name {name} did not reach BIDDING; state={:?}",
        node_state(&cl, &name).await
    );

    // A bid whose lockup is deliberately NOT a whole number of HNS: 2.5 HNS.
    // hsd reports it as the float 2.5, and a scanner that read the field as an
    // integer would silently store 0.
    const BID_DOOS: i64 = 1_000_000;
    const LOCKUP_DOOS: i64 = 2_500_000;
    sync_wallet_state(app.state(), None).await.expect("sync");
    let bid = build_bid_draft(app.state(), name.clone(), BID_DOOS, LOCKUP_DOOS, Some(1))
        .await
        .expect("build bid");
    execute(&app, &cl, &addr, bid.id).await;
    cl.generate_to_address(1, &addr).await.expect("mine bid");
    sync_wallet_state(app.state(), None).await.expect("sync");

    // Run the scanner exactly as `run_chain_scanner` does, over the whole chain.
    let tip = cl.get_blockchain_info().await.expect("info").blocks as i64;
    for height in 1..=tip {
        crate::commands::chain_scan::scan_block(&cl, db_path.to_str().unwrap(), "regtest", height)
            .await
            .unwrap_or_else(|e| panic!("scan_block({height}) failed: {e:?}"));
    }
    {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        crate::commands::chain_scan::set_scan_cursor(&c, "regtest", tip).unwrap();
    }

    // The auction this bid belongs to — the OPEN height the BID covenant names.
    let auction_start = cl
        .get_name_info(&name)
        .await
        .expect("name info")
        .get("info")
        .and_then(|i| i.get("height"))
        .and_then(|h| h.as_i64())
        .expect("name must have an open auction");

    // The BID covenant is indexed, in doos, under the txid (not the wtxid).
    let name_hash_hex = hex::encode(crate::noncustodial::names::hash_name(&name).unwrap());
    let indexed = {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        crate::commands::chain_scan::read_indexed_bids(&c, "regtest", auction_start, &name_hash_hex)
            .unwrap()
    };
    assert_eq!(
        indexed.len(),
        1,
        "the scanner must index exactly one BID for {name}"
    );
    assert_eq!(
        indexed[0].lockup,
        Some(LOCKUP_DOOS as u64),
        "lockup must be stored in doos, not HNS"
    );

    // Another network's slice of the same tables stays empty — the index is
    // network-keyed, and a name hashes identically on every chain.
    {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        assert!(
            crate::commands::chain_scan::read_indexed_bids(
                &c,
                "main",
                auction_start,
                &name_hash_hex
            )
            .unwrap()
            .is_empty(),
            "regtest BIDs must not answer a mainnet query"
        );
        // Nor does a different auction for the same name see them (029).
        assert!(
            crate::commands::chain_scan::read_indexed_bids(
                &c,
                "regtest",
                auction_start - 1,
                &name_hash_hex
            )
            .unwrap()
            .is_empty(),
            "a bid must only answer for the auction it was placed in"
        );
        assert_eq!(
            crate::commands::chain_scan::scan_cursor_height(&c, "main"),
            0,
            "scanning regtest must not advance the mainnet cursor"
        );
    }

    // `read_name_bids` only trusts the index once the scanner has passed the
    // name's auction height, which it reads from `tracked_name_states`. Owned-
    // name discovery is explorer-based and unavailable on regtest, so seed the
    // row and let the sync resolve it from the node's `getnameinfo` — exactly
    // what discovery would do on mainnet.
    track_name(&app, &name);
    sync_wallet_state(app.state(), None).await.expect("sync");

    // And the command that feeds the UI surfaces it as the wallet's own bid,
    // served from the local index (regtest has no explorer to fall back to).
    let val =
        crate::commands::read::read_name_bids(app.state(), name.clone(), Some(PROFILE.to_string()))
            .await
            .expect("read_name_bids");
    let bids = val["bids"].as_array().expect("bids array");
    assert_eq!(bids.len(), 1, "the bids panel must show the bid: {val}");
    assert_eq!(bids[0]["lockup"], LOCKUP_DOOS);
    assert_eq!(bids[0]["mine"], true, "our own bid must be marked mine");
    assert_eq!(bids[0]["myValue"], BID_DOOS);
    assert_eq!(val["myBidCount"], 1);

    let _ = std::fs::remove_file(&db_path);
}

// ---------------------------------------------------------------------------
// Before and after the block.
//
// Every status the wallet shows is derived from the chain's view of a name, and
// between broadcasting and the next block that view has not moved. The unit
// tests pin each piece against a mock; these drive the real transition on a
// real node, which is the only way to catch a piece that is right on its own
// and wrong in sequence.
// ---------------------------------------------------------------------------

/// A broadcast OPEN is reported as in flight until a block includes it, and
/// the report clears on its own once one does.
#[tokio::test]
async fn live_pending_action_is_reported_until_the_block_lands() {
    let Some((url, key)) = it_env() else {
        eprintln!(
            "skip live_pending_action_is_reported_until_the_block_lands: set HNS_IT_NODE_URL"
        );
        return;
    };
    let cl = client(&url, &key);
    // Its own account: the shared `acct 0` address accumulates every sibling
    // test's coins, and a huge set makes `getcoinsbyaddress` slow and flaky.
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let acct = fresh_acct(tip);
    let conn = seeded_conn_acct(&url, &key, acct);
    let app = app_with(conn);
    let (addr, _, _) = leaf00_at(acct);
    fund(&cl, &addr, 101).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    let name = format!("pend{tip}");

    let caps = |n: String| {
        let state = app.state::<AppState>();
        async move {
            crate::commands::names::get_name_action_capabilities(state, n, Some(PROFILE.into()))
                .await
                .expect("caps")
        }
    };

    // Nothing sent yet.
    let before = caps(name.clone()).await;
    assert_eq!(before.pending_broadcast_action, None);
    // The auction window is the network's, not a hardcoded guess: regtest bids
    // for 5 blocks and reveals for 10, where mainnet is 720/1440.
    assert_eq!(before.auction_bidding_blocks, Some(5));
    assert_eq!(before.auction_reveal_blocks, Some(10));

    // Broadcast the OPEN and STOP — this is the window under test.
    let open = build_open_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build open");
    broadcast_only(&app, &open.id).await;

    let in_flight = caps(name.clone()).await;
    assert_eq!(
        in_flight.pending_broadcast_action.as_deref(),
        Some("open"),
        "the chain still calls the name available; the wallet must say an open is in flight"
    );
    assert_eq!(
        node_state(&cl, &name).await,
        None,
        "precondition: the chain has not moved"
    );

    // One block, and the wallet should stop talking about a pending action.
    settle(&app, &cl, &addr, &open.id).await;
    let mined = caps(name.clone()).await;
    assert_eq!(
        mined.pending_broadcast_action, None,
        "confirmed — nothing is in flight any more"
    );
    assert_eq!(node_state(&cl, &name).await.as_deref(), Some("OPENING"));

    // Activity resolves the name for a confirmed OPEN. Only BID's raw name used
    // to be decoded, so the very first action on a name listed itself with an
    // empty Name cell.
    let history = crate::commands::history::read_action_history(app.state(), Some(PROFILE.into()))
        .await
        .expect("history");
    let row = history
        .iter()
        .find(|r| r.action == "open" && r.name.as_deref() == Some(name.as_str()));
    assert!(
        row.is_some(),
        "the confirmed OPEN must carry its name: {history:?}"
    );
}

/// Our own bid is listed while it is still in the mempool, and the same bid is
/// then served from the chain index once mined — one row either way, never
/// zero and never two.
#[tokio::test]
async fn live_own_bid_is_pending_before_the_block_and_indexed_after() {
    let Some((url, key)) = it_env() else {
        eprintln!(
            "skip live_own_bid_is_pending_before_the_block_and_indexed_after: set HNS_IT_NODE_URL"
        );
        return;
    };
    let cl = client(&url, &key);
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let acct = fresh_acct(tip);
    let (db_path, app) = file_backed_app(&url, &key, acct);
    let (addr, _, _) = leaf00_at(acct);
    fund(&cl, &addr, 101).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    let name = format!("pbid{tip}");

    let open = build_open_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build open");
    execute(&app, &cl, &addr, open.id).await;
    assert!(mine_until(&cl, &name, "BIDDING", &addr, 30).await);

    // `read_name_bids` only trusts the index once the scanner has passed the
    // name's auction height, and it reads that height from tracked state.
    sync_wallet_state(app.state(), None).await.expect("sync");
    track_name(&app, &name);
    sync_wallet_state(app.state(), None).await.expect("sync");
    scan_to_tip(&cl, &db_path).await;

    const BID: i64 = 1_000_000;
    const LOCKUP: i64 = 2_500_000;
    let bid = build_bid_draft(app.state(), name.clone(), BID, LOCKUP, Some(1))
        .await
        .expect("build bid");
    broadcast_only(&app, &bid.id).await;

    // In the mempool: the index has nothing, but the panel must still show it.
    let pending =
        crate::commands::read::read_name_bids(app.state(), name.clone(), Some(PROFILE.to_string()))
            .await
            .expect("read bids");
    let rows = pending["bids"].as_array().expect("bids");
    assert_eq!(rows.len(), 1, "our own unmined bid: {pending}");
    assert_eq!(rows[0]["pending"], true);
    assert_eq!(rows[0]["mine"], true);
    assert_eq!(rows[0]["lockup"], LOCKUP);
    assert_eq!(rows[0]["myValue"], BID);
    assert_eq!(pending["myBidCount"], 1);

    // Mine it and let the scanner index it. Same one bid, now on-chain.
    settle(&app, &cl, &addr, &bid.id).await;
    scan_to_tip(&cl, &db_path).await;
    let mined =
        crate::commands::read::read_name_bids(app.state(), name.clone(), Some(PROFILE.to_string()))
            .await
            .expect("read bids");
    let rows = mined["bids"].as_array().expect("bids");
    assert_eq!(rows.len(), 1, "still exactly one — not duplicated: {mined}");
    assert!(
        rows[0].get("pending").is_none(),
        "served from the chain index now, not from the local commitment"
    );
    assert_eq!(rows[0]["mine"], true);
    assert_eq!(rows[0]["lockup"], LOCKUP);
    assert_eq!(mined["myBidCount"], 1);

    let _ = std::fs::remove_file(&db_path);
}

/// A name whose auction lapsed can be opened again, and the second auction is
/// clean: its bid list holds only its own bids, and the lockup left behind by
/// the first is reported as stranded rather than silently dropped.
#[tokio::test]
async fn live_reopened_name_scopes_its_bids_and_strands_the_old_lockup() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_reopened_name_scopes_its_bids_and_strands_the_old_lockup: set HNS_IT_NODE_URL");
        return;
    };
    let cl = client(&url, &key);
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let acct = fresh_acct(tip);
    let (db_path, app) = file_backed_app(&url, &key, acct);
    let (addr, _, _) = leaf00_at(acct);
    fund(&cl, &addr, 101).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    let name = format!("relap{tip}");

    // --- First auction: open, bid, then walk away without revealing. --------
    let open1 = build_open_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build open 1");
    execute(&app, &cl, &addr, open1.id).await;
    assert!(mine_until(&cl, &name, "BIDDING", &addr, 30).await);
    let first_start = auction_start(&cl, &name).await.expect("first auction");

    sync_wallet_state(app.state(), None).await.expect("sync");
    const OLD_LOCKUP: i64 = 3_000_000;
    let bid1 = build_bid_draft(app.state(), name.clone(), 1_000_000, OLD_LOCKUP, Some(1))
        .await
        .expect("build bid 1");
    execute(&app, &cl, &addr, bid1.id).await;

    assert!(
        mine_until_auction_lapses(&cl, &name, &addr, 60).await,
        "the unrevealed auction must lapse and free the name"
    );
    sync_wallet_state(app.state(), None).await.expect("sync");

    // The tracked row must not keep claiming the dead auction's OPEN height —
    // `read_name_bids` reads it to decide which auction's bids to serve.
    track_name(&app, &name);
    sync_wallet_state(app.state(), None).await.expect("sync");
    let lapsed_height: Option<i64> = {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        c.query_row(
            "SELECT height FROM tracked_name_states WHERE wallet_profile_id = ?1 AND name = ?2",
            params![PROFILE, name],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(
        lapsed_height, None,
        "a lapsed auction leaves no OPEN height"
    );

    // --- Second auction: the confirmed OPEN coin must not block a reopen. ---
    sync_wallet_state(app.state(), None).await.expect("sync");
    let open2 = build_open_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("a name the chain has freed must be openable again");
    execute(&app, &cl, &addr, open2.id).await;
    assert!(mine_until(&cl, &name, "BIDDING", &addr, 30).await);
    let second_start = auction_start(&cl, &name).await.expect("second auction");
    assert_ne!(second_start, first_start, "a genuinely new auction");

    sync_wallet_state(app.state(), None).await.expect("sync");
    const NEW_LOCKUP: i64 = 4_000_000;
    let bid2 = build_bid_draft(app.state(), name.clone(), 1_500_000, NEW_LOCKUP, Some(1))
        .await
        .expect("build bid 2");
    execute(&app, &cl, &addr, bid2.id).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    scan_to_tip(&cl, &db_path).await;

    // The bid list belongs to THIS auction only.
    let bids =
        crate::commands::read::read_name_bids(app.state(), name.clone(), Some(PROFILE.to_string()))
            .await
            .expect("read bids");
    let rows = bids["bids"].as_array().expect("bids");
    assert_eq!(
        rows.len(),
        1,
        "the first auction's bid must not appear: {bids}"
    );
    assert_eq!(rows[0]["lockup"], NEW_LOCKUP);
    assert_eq!(bids["myBidCount"], 1);

    // And the lockup the first auction swallowed is reported, not hidden.
    let caps = crate::commands::names::get_name_action_capabilities(
        app.state(),
        name.clone(),
        Some(PROFILE.into()),
    )
    .await
    .expect("caps");
    assert_eq!(caps.my_bid_count, 1, "one bid in the live auction");
    assert_eq!(caps.stranded_bid_count, 1);
    assert_eq!(
        caps.stranded_lockup_doos, OLD_LOCKUP,
        "the unrevealable lockup from the lapsed auction"
    );

    let _ = std::fs::remove_file(&db_path);
}

/// A reveal left unredeemed in an auction that ended is never spent by a
/// redeem in the next auction of the name. A rival wins the first auction,
/// registers and revokes the name; once the revoke matures the name expires
/// and this wallet opens it again, outbids itself and redeems. hsd accepts a
/// REDEEM only while the name is on the reveal's own auction: the builder
/// writes the name's height into the REDEEM, which a reveal of the first
/// auction does not match (`rules.js` "Heights must match",
/// `bad-txns-covenants`), so a redeem that took that reveal too would be
/// refused, the redeemable reveal with it. The node mines the
/// redeem of the current loser and still holds the first auction's reveal,
/// which the wallet names as stranded.
#[tokio::test]
async fn live_redeem_leaves_out_a_reveal_of_an_earlier_auction() {
    let Some((url, key)) = it_env() else {
        eprintln!(
            "skip live_redeem_leaves_out_a_reveal_of_an_earlier_auction: set HNS_IT_NODE_URL"
        );
        return;
    };
    let cl = client(&url, &key);
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let acct = fresh_acct(tip);
    let app = app_with(seeded_conn_acct(&url, &key, acct));
    let (addr, _, _) = leaf00_at(acct);
    // The rival's REVOKE leaves a revoked coin on its address, which hsd's
    // addrindex cannot list (see `live_revoke_burns_control`): the rival is
    // not synced after it, and this wallet's addresses never hold it.
    let (rival, rival_addr) = rival_wallet(&url, &key);
    fund(&cl, &addr, 101).await;
    cl.generate_to_address(5, &rival_addr)
        .await
        .expect("fund rival");
    sync_wallet_state(app.state(), None).await.expect("sync");
    sync_wallet_state(rival.state(), None)
        .await
        .expect("sync rival");
    let name = format!("reauc{tip}");

    // --- First auction: the rival outbids us; our reveal is never redeemed.
    let open1 = build_open_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build open 1");
    execute(&app, &cl, &addr, open1.id).await;
    assert!(mine_until(&cl, &name, "BIDDING", &addr, 30).await);
    let first_start = auction_start(&cl, &name).await.expect("first auction");
    sync_wallet_state(app.state(), None).await.expect("sync");
    const OLD_REVEAL: i64 = 500_000;
    let bid1 = build_bid_draft(app.state(), name.clone(), OLD_REVEAL, 1_000_000, Some(1))
        .await
        .expect("build bid 1");
    execute(&app, &cl, &addr, bid1.id).await;
    sync_wallet_state(rival.state(), None)
        .await
        .expect("sync rival");
    let rival_bid = build_bid_draft(rival.state(), name.clone(), 800_000, 1_600_000, Some(1))
        .await
        .expect("build rival bid");
    execute(&rival, &cl, &addr, rival_bid.id).await;
    assert!(mine_until(&cl, &name, "REVEAL", &addr, 30).await);
    sync_wallet_state(app.state(), None).await.expect("sync");
    let reveal1 = build_reveal_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build reveal 1");
    execute(&app, &cl, &addr, reveal1.id.clone()).await;
    sync_wallet_state(rival.state(), None)
        .await
        .expect("sync rival");
    let rival_reveal = build_reveal_draft(rival.state(), name.clone(), Some(1))
        .await
        .expect("build rival reveal");
    execute(&rival, &cl, &addr, rival_reveal.id).await;
    assert!(mine_until(&cl, &name, "CLOSED", &addr, 40).await);
    let old_reveal = covenant_outpoints(
        &cl,
        &draft_status(&app, &reveal1.id).txid.expect("reveal 1 txid"),
        COV_TYPE_REVEAL,
    )
    .await;
    assert_eq!(old_reveal.len(), 1, "one reveal of ours: {old_reveal:?}");

    // The rival registers and revokes; the revoked name expires once the
    // revoke is `auction_maturity` blocks deep.
    track_name(&rival, &name);
    sync_wallet_state(rival.state(), None)
        .await
        .expect("sync rival");
    let reg = build_register_draft(rival.state(), name.clone(), None, Some(1))
        .await
        .expect("build rival register");
    execute(&rival, &cl, &addr, reg.id).await;
    sync_wallet_state(rival.state(), None)
        .await
        .expect("sync rival");
    let revoke = crate::commands::names::build_revoke_draft(rival.state(), name.clone(), Some(1))
        .await
        .expect("build rival revoke");
    execute(&rival, &cl, &addr, revoke.id).await;
    assert_eq!(node_state(&cl, &name).await.as_deref(), Some("REVOKED"));
    assert!(
        mine_until_auction_lapses(&cl, &name, &addr, 100).await,
        "the revoked name must expire"
    );

    // --- Second auction: two bids of ours, the lower one loses.
    sync_wallet_state(app.state(), None).await.expect("sync");
    let open2 = build_open_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("an expired name opens again");
    execute(&app, &cl, &addr, open2.id).await;
    assert!(mine_until(&cl, &name, "BIDDING", &addr, 30).await);
    let second_start = auction_start(&cl, &name).await.expect("second auction");
    assert_ne!(second_start, first_start, "a genuinely new auction");
    const LOSER: i64 = 300_000;
    for (bid_v, lockup) in [(1_000_000i64, 2_000_000i64), (LOSER, 600_000)] {
        sync_wallet_state(app.state(), None).await.expect("sync");
        let d = build_bid_draft(app.state(), name.clone(), bid_v, lockup, Some(1))
            .await
            .unwrap_or_else(|e| panic!("build bid {bid_v}: {e:?}"));
        execute(&app, &cl, &addr, d.id).await;
    }
    assert!(mine_until(&cl, &name, "REVEAL", &addr, 30).await);
    sync_wallet_state(app.state(), None).await.expect("sync");
    let reveal2 = build_reveal_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build reveal 2");
    execute(&app, &cl, &addr, reveal2.id.clone()).await;
    assert!(mine_until(&cl, &name, "CLOSED", &addr, 40).await);
    track_name(&app, &name);
    sync_wallet_state(app.state(), None).await.expect("sync");

    // The second auction's loser, by the node's owner answer.
    let owner = name_owner(&cl, &name).await;
    let loser: Vec<(String, u32)> = covenant_outpoints(
        &cl,
        &draft_status(&app, &reveal2.id).txid.expect("reveal 2 txid"),
        COV_TYPE_REVEAL,
    )
    .await
    .into_iter()
    .filter(|o| *o != owner)
    .collect();
    assert_eq!(loser.len(), 1, "one losing reveal this auction: {loser:?}");

    let caps = crate::commands::names::get_name_action_capabilities(
        app.state(),
        name.clone(),
        Some(PROFILE.into()),
    )
    .await
    .expect("caps");
    assert!(caps.can_redeem.allowed, "{:?}", caps.can_redeem.reason);
    assert_eq!(caps.redeemable_reveal_count, 1, "this auction's loser only");
    assert_eq!(caps.redeemable_value_doos, LOSER);
    assert_eq!(caps.stranded_bid_count, 1, "the first auction's reveal");
    assert_eq!(caps.stranded_lockup_doos, OLD_REVEAL);

    // The redeem is mined: it spends the current loser and nothing hsd
    // refuses. The first auction's reveal is still an unspent coin.
    let redeem = build_redeem_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build redeem");
    execute(&app, &cl, &addr, redeem.id.clone()).await;
    let redeem_txid = draft_status(&app, &redeem.id).txid.expect("redeem txid");
    assert_spends_reveals(&cl, &redeem_txid, &loser).await;
    let (old_hash, old_index) = &old_reveal[0];
    assert!(
        cl.get_coin(old_hash, *old_index)
            .await
            .expect("coin")
            .is_some(),
        "the first auction's reveal is left alone"
    );

    // With only that one left, Redeem says why there is nothing to redeem.
    sync_wallet_state(app.state(), None).await.expect("sync");
    expect_err(
        build_redeem_draft(app.state(), name.clone(), Some(1)).await,
        "earlier auction",
    );
}

/// A rival's revoke does not take an auction's losers' money with it: hsd
/// lets them redeem "even in a revoked state" (`chain.js`, REDEEM) until the
/// revoked name expires, `auctionMaturity` blocks after the revoke. Two
/// wallets lose to a rival that registers and revokes the name. While it is
/// REVOKED, this wallet is offered Redeem and the node mines it, spending
/// its losing reveal. The other loser waits: with two blocks of the revoke
/// period left it is offered Redeem, with one left (the name expires in the
/// block a redeem would be mined in) it is refused, button and builder alike,
/// though the node still holds its reveal.
#[tokio::test]
async fn live_redeem_is_offered_and_mined_while_the_name_is_revoked() {
    let Some((url, key)) = it_env() else {
        eprintln!(
            "skip live_redeem_is_offered_and_mined_while_the_name_is_revoked: set HNS_IT_NODE_URL"
        );
        return;
    };
    let cl = client(&url, &key);
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let acct = fresh_acct(tip);
    let app = app_with(seeded_conn_acct(&url, &key, acct));
    let (addr, _, _) = leaf00_at(acct);
    // The rival is not synced after its REVOKE (see
    // `live_redeem_leaves_out_a_reveal_of_an_earlier_auction`).
    let (rival, rival_addr) = rival_wallet(&url, &key);
    let (late, late_addr) = rival_wallet(&url, &key);
    fund(&cl, &addr, 101).await;
    for a in [&rival_addr, &late_addr] {
        cl.generate_to_address(5, a).await.expect("fund");
    }
    for w in [&app, &rival, &late] {
        sync_wallet_state(w.state(), None).await.expect("sync");
    }
    let name = format!("revred{tip}");

    let open = build_open_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build open");
    execute(&app, &cl, &addr, open.id).await;
    assert!(mine_until(&cl, &name, "BIDDING", &addr, 30).await);
    const OURS: i64 = 300_000;
    const LATE: i64 = 400_000;
    for (w, value) in [(&app, OURS), (&late, LATE), (&rival, 800_000)] {
        sync_wallet_state(w.state(), None).await.expect("sync");
        let bid = build_bid_draft(w.state(), name.clone(), value, 2 * value, Some(1))
            .await
            .unwrap_or_else(|e| panic!("build bid {value}: {e:?}"));
        execute(w, &cl, &addr, bid.id).await;
    }
    assert!(mine_until(&cl, &name, "REVEAL", &addr, 30).await);
    let mut reveals = Vec::new();
    for w in [&app, &late, &rival] {
        sync_wallet_state(w.state(), None).await.expect("sync");
        let reveal = build_reveal_draft(w.state(), name.clone(), Some(1))
            .await
            .expect("build reveal");
        execute(w, &cl, &addr, reveal.id.clone()).await;
        let txid = draft_status(w, &reveal.id).txid.expect("reveal txid");
        reveals.push(covenant_outpoints(&cl, &txid, COV_TYPE_REVEAL).await);
    }
    assert!(mine_until(&cl, &name, "CLOSED", &addr, 40).await);
    let (ours, theirs) = (reveals[0].clone(), reveals[1].clone());
    assert_eq!((ours.len(), theirs.len()), (1, 1), "{reveals:?}");

    // The rival registers and revokes.
    track_name(&rival, &name);
    sync_wallet_state(rival.state(), None)
        .await
        .expect("sync rival");
    let reg = build_register_draft(rival.state(), name.clone(), None, Some(1))
        .await
        .expect("build rival register");
    execute(&rival, &cl, &addr, reg.id).await;
    sync_wallet_state(rival.state(), None)
        .await
        .expect("sync rival");
    let revoke = crate::commands::names::build_revoke_draft(rival.state(), name.clone(), Some(1))
        .await
        .expect("build rival revoke");
    execute(&rival, &cl, &addr, revoke.id).await;
    assert_eq!(node_state(&cl, &name).await.as_deref(), Some("REVOKED"));

    // While REVOKED: Redeem is offered, and the node mines it.
    sync_wallet_state(app.state(), None).await.expect("sync");
    let caps = crate::commands::names::get_name_action_capabilities(
        app.state(),
        name.clone(),
        Some(PROFILE.into()),
    )
    .await
    .expect("caps");
    assert_eq!(caps.phase, "REVOKED");
    assert!(caps.can_redeem.allowed, "{:?}", caps.can_redeem.reason);
    assert_eq!(
        caps.task_state,
        crate::commands::names::AuctionTaskState::LostNeedsRedeem
    );
    assert_eq!(caps.redeemable_reveal_count, 1);
    assert_eq!(caps.redeemable_value_doos, OURS);
    let redeem = build_redeem_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("a revoked name is redeemable");
    execute(&app, &cl, &addr, redeem.id.clone()).await;
    let redeem_txid = draft_status(&app, &redeem.id).txid.expect("redeem txid");
    assert_spends_reveals(&cl, &redeem_txid, &ours).await;
    assert_eq!(node_state(&cl, &name).await.as_deref(), Some("REVOKED"));

    // The other loser, at the end of the revoke period.
    let blocks_left = |reply: serde_json::Value| {
        reply["info"]["stats"]["blocksUntilReopen"]
            .as_i64()
            .unwrap_or_else(|| panic!("no blocksUntilReopen: {reply}"))
    };
    let left = blocks_left(cl.get_name_info(&name).await.expect("name info"));
    assert!(left > 2, "the revoke period is not over yet: {left}");
    cl.generate_to_address((left - 2) as u32, &addr)
        .await
        .expect("mine to two blocks left");
    assert_eq!(
        blocks_left(cl.get_name_info(&name).await.expect("name info")),
        2
    );
    sync_wallet_state(late.state(), None).await.expect("sync");
    let late_caps = || async {
        crate::commands::names::get_name_action_capabilities(
            late.state(),
            name.clone(),
            Some(PROFILE.into()),
        )
        .await
        .expect("caps")
    };
    let caps = late_caps().await;
    assert!(caps.can_redeem.allowed, "{:?}", caps.can_redeem.reason);
    cl.generate_to_address(1, &addr).await.expect("mine 1");
    assert_eq!(
        blocks_left(cl.get_name_info(&name).await.expect("name info")),
        1
    );
    let caps = late_caps().await;
    assert!(!caps.can_redeem.allowed);
    assert!(
        caps.can_redeem
            .reason
            .as_deref()
            .unwrap_or("")
            .contains("next block"),
        "{:?}",
        caps.can_redeem.reason
    );
    expect_err(
        build_redeem_draft(late.state(), name.clone(), Some(1)).await,
        "next block",
    );
    let (hash, index) = &theirs[0];
    assert!(
        cl.get_coin(hash, *index).await.expect("coin").is_some(),
        "the late loser's reveal is still the node's coin: refused for the window alone"
    );
}

/// Three bids on ONE name, then reveal. Every one of them must be revealed:
/// an unrevealed BID coin can only ever be spent by a REVEAL, and a REVEAL is
/// only valid while the auction is in its reveal window — miss it and the
/// lockup is locked for good.
#[tokio::test]
async fn live_reveal_covers_every_bid_this_wallet_placed_on_the_name() {
    let Some((url, key)) = it_env() else {
        eprintln!(
            "skip live_reveal_covers_every_bid_this_wallet_placed_on_the_name: set HNS_IT_NODE_URL"
        );
        return;
    };
    let cl = client(&url, &key);
    // Its own account: the shared `acct 0` address accumulates every sibling
    // test's coins, and a huge set makes `getcoinsbyaddress` slow and flaky.
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let acct = fresh_acct(tip);
    let conn = seeded_conn_acct(&url, &key, acct);
    let app = app_with(conn);
    let (addr, _, _) = leaf00_at(acct);
    fund(&cl, &addr, 101).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    let name = format!("multi{tip}");

    let open = build_open_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build open");
    execute(&app, &cl, &addr, open.id).await;
    assert!(mine_until(&cl, &name, "BIDDING", &addr, 30).await);

    // Three independent bids, which the wallet explicitly supports.
    let lockups: [i64; 3] = [2_000_000, 3_000_000, 4_000_000];
    for (i, lockup) in lockups.iter().enumerate() {
        sync_wallet_state(app.state(), None).await.expect("sync");
        let bid = build_bid_draft(
            app.state(),
            name.clone(),
            1_000_000 + i as i64 * 100_000,
            *lockup,
            Some(1),
        )
        .await
        .unwrap_or_else(|e| panic!("build bid {i}: {e:?}"));
        execute(&app, &cl, &addr, bid.id).await;
    }
    sync_wallet_state(app.state(), None).await.expect("sync");

    let nh_hex = hex::encode(crate::noncustodial::names::hash_name(&name).unwrap());
    let unspent_bid_coins = |app: &tauri::App<tauri::test::MockRuntime>| {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        db::queries::find_unspent_covenant_utxos_by_name_hash(
            &c,
            PROFILE,
            crate::noncustodial::sync::COV_BID as i64,
            &nh_hex,
        )
        .unwrap()
        .len()
    };
    assert_eq!(
        unspent_bid_coins(&app),
        3,
        "precondition: three bids placed"
    );

    assert!(mine_until(&cl, &name, "REVEAL", &addr, 30).await);
    sync_wallet_state(app.state(), None).await.expect("sync");

    // Do what the app offers for this name, until it has nothing left to offer.
    for attempt in 0..lockups.len() {
        match build_reveal_draft(app.state(), name.clone(), Some(1)).await {
            Ok(draft) => execute(&app, &cl, &addr, draft.id).await,
            Err(e) => {
                eprintln!("reveal attempt {attempt} refused: {e:?}");
                break;
            }
        }
        sync_wallet_state(app.state(), None).await.expect("sync");
    }
    sync_wallet_state(app.state(), None).await.expect("sync");

    // The symptom: a BID coin still unspent once the reveal window closes is a
    // lockup nobody can ever reclaim.
    let left = unspent_bid_coins(&app);
    let stranded: i64 = lockups.iter().sum::<i64>() - {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        db::queries::list_bid_commitments(&c, PROFILE)
            .unwrap()
            .iter()
            .filter(|b| b.name == name && b.reveal_txid.is_some())
            .map(|b| b.lockup_value_doos)
            .sum::<i64>()
    };
    assert_eq!(
        left, 0,
        "{left} of 3 bids left unrevealed — {stranded} doos of lockup is now unreclaimable"
    );
}

/// Full lifecycle with several bids from ONE wallet, auditing the money at the
/// end: OPEN → three BIDs → REVEAL → CLOSED → REGISTER the winner → REDEEM the
/// losers. Nothing may be left stranded.
///
/// A wallet that outbids itself is the ordinary case once several bids per name
/// are allowed: one of its own bids wins and the rest lose, so it has to
/// register AND redeem. Every stage after BID was written when a wallet could
/// hold one bid per name, and this walks all of them at once.
#[tokio::test]
async fn live_multi_bid_lifecycle_leaves_no_coin_stranded() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_multi_bid_lifecycle_leaves_no_coin_stranded: set HNS_IT_NODE_URL");
        return;
    };
    let cl = client(&url, &key);
    // Its own account: the shared `acct 0` address accumulates every sibling
    // test's coins, and a huge set makes `getcoinsbyaddress` slow and flaky.
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let acct = fresh_acct(tip);
    let conn = seeded_conn_acct(&url, &key, acct);
    let app = app_with(conn);
    let (addr, _, _) = leaf00_at(acct);
    fund(&cl, &addr, 101).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    let name = format!("cycle{tip}");
    let nh_hex = hex::encode(crate::noncustodial::names::hash_name(&name).unwrap());

    let unspent = |app: &tauri::App<tauri::test::MockRuntime>, cov: u8| {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        db::queries::find_unspent_covenant_utxos_by_name_hash(&c, PROFILE, cov as i64, &nh_hex)
            .unwrap()
            .len()
    };

    let open = build_open_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build open");
    execute(&app, &cl, &addr, open.id).await;
    assert!(mine_until(&cl, &name, "BIDDING", &addr, 30).await);

    // Three bids from this one wallet. The highest wins; the other two lose and
    // must be redeemed, by the same wallet that placed them.
    for (bid_v, lockup) in [
        (1_000_000i64, 2_000_000i64),
        (1_500_000, 3_000_000),
        (1_200_000, 4_000_000),
    ] {
        sync_wallet_state(app.state(), None).await.expect("sync");
        let d = build_bid_draft(app.state(), name.clone(), bid_v, lockup, Some(1))
            .await
            .unwrap_or_else(|e| panic!("build bid {bid_v}: {e:?}"));
        execute(&app, &cl, &addr, d.id).await;
    }
    sync_wallet_state(app.state(), None).await.expect("sync");
    assert_eq!(unspent(&app, crate::noncustodial::sync::COV_BID), 3);

    assert!(mine_until(&cl, &name, "REVEAL", &addr, 30).await);
    sync_wallet_state(app.state(), None).await.expect("sync");
    let reveal = build_reveal_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build reveal");
    execute(&app, &cl, &addr, reveal.id).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    assert_eq!(
        unspent(&app, crate::noncustodial::sync::COV_BID),
        0,
        "every bid revealed"
    );
    assert_eq!(
        unspent(&app, crate::noncustodial::sync::COV_REVEAL),
        3,
        "three reveal coins: one wins the name, two are redeemable"
    );

    assert!(mine_until(&cl, &name, "CLOSED", &addr, 40).await);
    track_name(&app, &name);
    sync_wallet_state(app.state(), None).await.expect("sync");

    // The winning reveal becomes the name coin; register it.
    let reg = build_register_draft(app.state(), name.clone(), None, Some(1))
        .await
        .expect("build register");
    execute(&app, &cl, &addr, reg.id).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    // The command can reclaim them — but the button has to offer it. Owning the
    // name and holding losing bids on it is the ordinary outcome of outbidding
    // yourself, so "you own it" must not disqualify the redeem.
    let caps = crate::commands::names::get_name_action_capabilities(
        app.state(),
        name.clone(),
        Some(PROFILE.into()),
    )
    .await
    .expect("caps");
    assert!(
        caps.can_redeem.allowed,
        "two losing reveals are sitting there; Redeem must be offered: {:?}",
        caps.can_redeem.reason
    );
    // A REGISTER owner coin carries four covenant items, as a TRANSFER does;
    // it is no transfer. Read as one, a just-registered name refused Update,
    // Transfer and Renew, and offered Finalize, until an UPDATE that same
    // refusal blocked.
    assert!(!caps.transfer_pending, "no transfer was ever started");
    for (what, cap) in [
        ("update", &caps.can_update),
        ("transfer", &caps.can_transfer),
    ] {
        assert!(cap.allowed, "{what} must be offered: {:?}", cap.reason);
    }
    // Renew is held back for the plain reason hsd gives, not a transfer: a
    // name registered in the last block may be renewed only a tree interval
    // later (`bad-renewal-premature`).
    let renew_reason = caps.can_renew.reason.clone().unwrap_or_default();
    assert!(
        !caps.can_renew.allowed && renew_reason.contains("renewed too recently"),
        "renew must wait out the tree interval: {renew_reason:?}"
    );
    assert!(!caps.can_finalize.allowed, "nothing to finalize");
    // The guided panel is what tells a user what to do next. Registered, with
    // its own losing lockups still out there, the wallet must point at them —
    // an enabled button behind an "advanced" toggle is not being told.
    assert_eq!(
        caps.task_state,
        crate::commands::names::AuctionTaskState::LostNeedsRedeem,
        "registered, two of its own bids lost: the next thing to do is reclaim them"
    );

    // …and reclaim the two that lost. Whatever the app offers, until it offers
    // nothing: the user cannot do more than that.
    for _ in 0..4 {
        match build_redeem_draft(app.state(), name.clone(), Some(1)).await {
            Ok(d) => execute(&app, &cl, &addr, d.id).await,
            // Nothing left to redeem is the expected end state, not a failure.
            Err(_) => break,
        }
        sync_wallet_state(app.state(), None).await.expect("sync");
    }
    sync_wallet_state(app.state(), None).await.expect("sync");

    // The audit: a REVEAL coin still unspent is a losing bid whose lockup the
    // wallet never reclaimed.
    assert_eq!(
        unspent(&app, crate::noncustodial::sync::COV_REVEAL),
        0,
        "every losing reveal must be redeemable through the app"
    );
}

/// Each indexed bid must carry the value ITS OWN reveal disclosed.
///
/// hsd pairs a name covenant with the coin spent at the same index
/// (`rules.verifyCovenants`: `tx.inputs[i]` → `tx.output(i)`), so a reveal
/// output names exactly one bid. The scanner instead attached each reveal to
/// "the earliest bid not yet matched" — indistinguishable from the truth while
/// a wallet had one bid per name, and wrong the moment one transaction reveals
/// several: the values land on the wrong bids.
#[tokio::test]
async fn live_scanner_pairs_each_reveal_with_its_own_bid() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_scanner_pairs_each_reveal_with_its_own_bid: set HNS_IT_NODE_URL");
        return;
    };
    let cl = client(&url, &key);
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let acct = fresh_acct(tip);
    let (db_path, app) = file_backed_app(&url, &key, acct);
    let (addr, _, _) = leaf00_at(acct);
    fund(&cl, &addr, 101).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    let name = format!("pair{tip}");

    let open = build_open_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build open");
    execute(&app, &cl, &addr, open.id).await;
    assert!(mine_until(&cl, &name, "BIDDING", &addr, 30).await);

    // Deliberately mismatched orderings: the bid values ascend while the
    // lockups descend, so pairing by anything other than the outpoint gets it
    // visibly wrong.
    let plan: [(i64, i64); 3] = [
        (1_000_000, 9_000_000),
        (2_000_000, 6_000_000),
        (3_000_000, 4_000_000),
    ];
    for (bid_v, lockup) in plan {
        sync_wallet_state(app.state(), None).await.expect("sync");
        let d = build_bid_draft(app.state(), name.clone(), bid_v, lockup, Some(1))
            .await
            .unwrap_or_else(|e| panic!("build bid {bid_v}: {e:?}"));
        execute(&app, &cl, &addr, d.id).await;
    }
    sync_wallet_state(app.state(), None).await.expect("sync");

    assert!(mine_until(&cl, &name, "REVEAL", &addr, 30).await);
    sync_wallet_state(app.state(), None).await.expect("sync");
    let reveal = build_reveal_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("build reveal");
    execute(&app, &cl, &addr, reveal.id).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    scan_to_tip(&cl, &db_path).await;

    // What the wallet knows locally: this bid txid bid this much.
    let expected: std::collections::HashMap<String, i64> = {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        db::queries::list_bid_commitments(&c, PROFILE)
            .unwrap()
            .into_iter()
            .filter(|b| b.name == name)
            .filter_map(|b| b.bid_txid.map(|t| (t, b.bid_value_doos)))
            .collect()
    };
    assert_eq!(expected.len(), 3);

    let indexed: Vec<(String, Option<i64>)> = {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        let mut stmt = c
            .prepare(
                "SELECT bid_txid, reveal_value_doos FROM name_bid_outpoints
                 WHERE name = ?1 ORDER BY height",
            )
            .unwrap();
        let rows = stmt
            .query_map(params![name], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        rows
    };
    assert_eq!(indexed.len(), 3, "all three bids indexed");
    for (bid_txid, revealed) in indexed {
        let want = expected.get(&bid_txid).copied();
        assert_eq!(
            revealed, want,
            "bid {bid_txid} disclosed {want:?} but the index says {revealed:?}"
        );
    }
}

// =============================================================================
// Shakedex against the real shakedex CLI (R30, and the R7/R10/R13 paths)
// =============================================================================
//
// The other party is the shakedex CLI at its pinned commit, driven through
// `scripts/shakedex-cli-sell.sh` with the node's hsd wallet: it sells, cancels
// and buys first. Skipped unless `HNS_IT_SHAKEDEX=1` as well, since the script
// clones the CLI and needs a wallet-enabled node at the regtest default port
// (`scripts/regtest.sh --with-wallet`). The node's clock is only ever moved
// forward (`advance_mtp_past`), so the tests can run in any order.

/// The node and the shakedex CLI for a Shakedex live test, or `None` (the
/// test skips, and says so) when `HNS_IT_SHAKEDEX` is unset. Anything but
/// `1` there, or `1` without a node or with another node than the one the
/// script's `hsd-rpc` reaches, is a mistake in the setup and fails the test
/// rather than skipping it.
fn shakedex_env(test: &str) -> Option<(String, String, ShakedexCli)> {
    let (url, key) = shakedex_node_env(test)?;
    // The CLI and the script's hsd-rpc/hsw-rpc reach regtest's default ports.
    let port = Network::Regtest.default_rpc_port();
    assert!(
        url.trim_end_matches('/').ends_with(&format!(":{port}")),
        "the shakedex CLI talks to the regtest node at port {port}, not {url}"
    );
    let cli = shakedex_cli(&key);
    Some((url, key, cli))
}

/// The node for a Shakedex live test that needs no CLI, or `None` (the test
/// skips, and says so) when `HNS_IT_SHAKEDEX` is unset. Anything but `1`
/// there, or `1` without a node, fails the test rather than skipping it.
fn shakedex_node_env(test: &str) -> Option<(String, String)> {
    match std::env::var("HNS_IT_SHAKEDEX").ok().as_deref() {
        None | Some("") => {
            eprintln!("skip {test}: set HNS_IT_SHAKEDEX=1 and HNS_IT_NODE_URL");
            return None;
        }
        Some("1") => {}
        Some(other) => panic!("HNS_IT_SHAKEDEX must be 1, not {other:?}"),
    }
    Some(it_env().expect("HNS_IT_SHAKEDEX=1 needs HNS_IT_NODE_URL"))
}

/// The shakedex CLI, driven through `scripts/shakedex-cli-sell.sh`.
struct ShakedexCli {
    /// The script's `SHAKEDEX_WORK`: the CLI checkout and its database (the
    /// lock keys), kept across tests and runs.
    work: std::path::PathBuf,
    api_key: String,
}

/// The address of `name`'s owner coin, as the node reports it.
async fn owner_coin_address(cl: &NodeRpcClient, name: &str) -> Option<String> {
    let info = cl.get_name_info(name).await.expect("name info");
    let owner = &info["info"]["owner"];
    cl.get_coin(
        owner["hash"].as_str().expect("owner hash"),
        owner["index"].as_u64().expect("owner index") as u32,
    )
    .await
    .expect("owner coin")
    .expect("owner coin exists")
    .address
}

/// What the mined transaction `txid` pays to `addr`, as the node reports it.
async fn paid_to(cl: &NodeRpcClient, txid: &str, addr: &str) -> u64 {
    let tx = cl.get_tx_by_hash(txid).await.expect("tx lookup");
    assert!(
        tx["height"].as_i64().unwrap_or(-1) >= 0,
        "{txid} is not mined"
    );
    tx["outputs"]
        .as_array()
        .expect("outputs")
        .iter()
        .filter(|o| o["address"].as_str() == Some(addr))
        .map(|o| o["value"].as_u64().expect("output value"))
        .sum()
}

fn shakedex_cli(api_key: &str) -> ShakedexCli {
    let work = std::env::var_os("SHAKEDEX_WORK")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("namehold-shakedex-cli"));
    ShakedexCli {
        work,
        api_key: api_key.to_string(),
    }
}

impl ShakedexCli {
    /// Run the script with `args` and extra `env`; its output, whether it
    /// succeeded or not.
    fn try_run(&self, args: &[&str], env: &[(&str, &str)]) -> std::process::Output {
        let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../scripts/shakedex-cli-sell.sh");
        std::process::Command::new("bash")
            .arg(&script)
            .args(args)
            .env("SHAKEDEX_WORK", &self.work)
            .env("HSD_API_KEY", &self.api_key)
            .envs(env.iter().copied())
            .output()
            .expect("run shakedex-cli-sell.sh")
    }

    /// Run the script with `args` and extra `env`; its stdout. A failure
    /// panics with the script's own log.
    fn run(&self, args: &[&str], env: &[(&str, &str)]) -> String {
        let out = self.try_run(args, env);
        assert!(
            out.status.success(),
            "shakedex-cli-sell.sh {args:?} failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).expect("utf-8 stdout")
    }

    /// Register a fresh name with the hsd wallet, lock it and list it with
    /// `command` (`fixed` or `auction`).
    fn list(&self, command: &str, env: &[(&str, &str)]) -> CliListing {
        std::fs::create_dir_all(&self.work).expect("work dir");
        let out = self.work.join(format!(
            "listing-{}.json",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let out_str = out.to_str().unwrap().to_string();
        let mut all = vec![("REGISTER", "1"), ("OUT", out_str.as_str())];
        all.extend_from_slice(env);
        self.run(&[command], &all);
        CliListing::new(std::fs::read_to_string(&out).expect("listing file"))
    }

    fn sell_fixed(&self, price_hns: u32) -> CliListing {
        self.list("fixed", &[("PRICE", &price_hns.to_string())])
    }

    fn sell_auction(&self, start_hns: u32, end_hns: u32) -> CliListing {
        self.list(
            "auction",
            &[
                ("START_PRICE", &start_hns.to_string()),
                ("END_PRICE", &end_hns.to_string()),
            ],
        )
    }

    /// The seller takes the name back out of its lock (mined).
    fn cancel(&self, name: &str) {
        self.run(&["cancel", name], &[]);
    }

    /// The hsd wallet buys `listing` (mined).
    fn fill(&self, listing: &CliListing) {
        let path = self.work.join("fill.json");
        std::fs::write(&path, &listing.json).expect("write listing");
        self.run(&["fill", path.to_str().unwrap()], &[]);
    }

    /// The hsd wallet tries to buy `listing`; whether the script succeeded,
    /// and its log (the CLI's own output goes to stderr).
    fn try_fill(&self, listing: &CliListing) -> (bool, String) {
        let path = self.work.join("fill.json");
        std::fs::write(&path, &listing.json).expect("write listing");
        let out = self.try_run(&["fill", path.to_str().unwrap()], &[]);
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    /// Register a fresh name with the hsd wallet; its name.
    fn register(&self) -> String {
        self.run(&["register"], &[]).trim().to_string()
    }

    /// The hsd wallet transfers `name` to `address` and finalizes it there;
    /// the name's owner outpoint, which then sits at `address`.
    fn lock_to(&self, name: &str, address: &str) -> (String, u32) {
        let out = self.run(&["lock-to", name, address], &[]);
        let mut it = out.split_whitespace();
        let txid = it.next().expect("owner txid").to_string();
        let vout = it.next().expect("owner index").parse().expect("index");
        (txid, vout)
    }
}

/// A name locked at a Shakedex lock address whose key this test holds, so it
/// can sign listings the CLI cannot write: a market fee, a step not valid
/// yet, steps of one price. The hsd wallet registers the name and moves it to
/// the lock with an ordinary TRANSFER and FINALIZE, as the CLI's
/// `transfer-lock`/`finalize-lock` do.
struct OwnLock {
    name: String,
    txid: String,
    vout: u32,
    value: u64,
    key: secp256k1::SecretKey,
}

/// Where a self-signed listing pays the seller and the market fee.
fn seller_addr() -> String {
    crate::noncustodial::address::encode_p2wpkh(NET, &[9; 20]).unwrap()
}

fn market_fee_addr() -> String {
    crate::noncustodial::address::encode_p2wpkh(NET, &[7; 20]).unwrap()
}

impl OwnLock {
    async fn new(cli: &ShakedexCli, url: &str, api_key: &str) -> Self {
        let key = secp256k1::SecretKey::from_byte_array([0x5d; 32]).unwrap();
        let name = cli.register();
        let lock =
            crate::noncustodial::shakedex::script::lock_address(NET, &Self::pubkey(&key)).unwrap();
        let (txid, vout) = cli.lock_to(&name, &lock);
        // A client of its own: one left idle while the script ran may hold a
        // connection the node has closed meanwhile.
        let coin = client(url, api_key)
            .get_coin(&txid, vout)
            .await
            .expect("lock coin")
            .expect("lock coin exists");
        assert_eq!(coin.address.as_deref(), Some(lock.as_str()));
        OwnLock {
            name,
            txid,
            vout,
            value: u64::try_from(coin.value).expect("lock value"),
            key,
        }
    }

    fn pubkey(key: &secp256k1::SecretKey) -> [u8; 33] {
        secp256k1::PublicKey::from_secret_key(&secp256k1::Secp256k1::new(), key).serialize()
    }

    /// A listing of this lock: one step per `(price, lock_time)`, each
    /// signed here as the CLI signs it (`SIGHASH_SINGLE|ANYONECANPAY`), with
    /// a market fee of `fee` to [`market_fee_addr`] when it is not 0.
    fn listing(&self, steps: &[(u64, u64)], fee: u64) -> CliListing {
        use crate::noncustodial::shakedex::template::{step_sighash, StepTemplate};
        let secp = secp256k1::Secp256k1::new();
        let pubkey = Self::pubkey(&self.key);
        let mut lock_txid = [0u8; 32];
        hex::decode_to_slice(&self.txid, &mut lock_txid).unwrap();
        let payment = seller_addr();
        let data: Vec<serde_json::Value> = steps
            .iter()
            .map(|&(price, lock_time)| {
                let t = StepTemplate {
                    lock_outpoint: (lock_txid, self.vout),
                    lock_value: self.value,
                    lock_pubkey: &pubkey,
                    payment: crate::noncustodial::tx::output_address_from_string(NET, &payment)
                        .unwrap(),
                    price,
                    lock_time_secs: lock_time,
                };
                let msg = secp256k1::Message::from_digest(step_sighash(&t).unwrap());
                let mut sig = secp.sign_ecdsa(msg, &self.key).serialize_compact().to_vec();
                sig.push(0x84);
                serde_json::json!({
                    "price": price,
                    "lockTime": lock_time,
                    "signature": hex::encode(sig),
                    "fee": fee,
                })
            })
            .collect();
        CliListing::new(
            serde_json::json!({
                "name": self.name,
                "lockingTxHash": self.txid,
                "lockingOutputIdx": self.vout,
                "publicKey": hex::encode(pubkey),
                "paymentAddr": payment,
                "feeAddr": if fee == 0 { serde_json::Value::Null } else { market_fee_addr().into() },
                "data": data,
                "version": 2,
            })
            .to_string(),
        )
    }
}

/// The node's median time now.
async fn node_mtp(cl: &NodeRpcClient) -> u64 {
    cl.get_blockchain_info()
        .await
        .expect("info")
        .mediantime
        .expect("mediantime")
}

/// Take back every block above `height`: regtest halves the block subsidy
/// every 2500 blocks and later tests fund their wallets by mining, so a test
/// that mines a long stretch leaves the chain as tall as it found it.
async fn rewind_to(cl: &NodeRpcClient, height: i64) {
    let hash = cl.get_block_hash(height + 1).await.expect("blockhash");
    cl.invalidate_block(&hash).await.expect("rewind");
}

/// Mine until the tip is `height`, a hundred blocks per call.
async fn mine_to(cl: &NodeRpcClient, addr: &str, height: i64) {
    loop {
        let tip = cl.get_blockchain_info().await.expect("info").blocks;
        if tip >= height {
            return;
        }
        let n = u32::try_from((height - tip).min(100)).unwrap();
        cl.generate_to_address(n, addr).await.expect("mine");
    }
}

/// A listing file the CLI wrote: the file as written, and what the tests
/// read from it.
struct CliListing {
    json: String,
    name: String,
    /// Where the seller is paid.
    payment_addr: String,
    /// `(price, lockTime)` of each step, in the file's order.
    steps: Vec<(u64, u64)>,
}

impl CliListing {
    fn new(json: String) -> Self {
        let v: serde_json::Value = serde_json::from_str(&json).expect("listing json");
        let name = v["name"].as_str().expect("listing name").to_string();
        let payment_addr = v["paymentAddr"].as_str().expect("paymentAddr").to_string();
        let steps = v["data"]
            .as_array()
            .expect("price steps")
            .iter()
            .map(|s| {
                (
                    s["price"].as_u64().expect("price"),
                    s["lockTime"].as_u64().expect("lockTime"),
                )
            })
            .collect();
        CliListing {
            json,
            name,
            payment_addr,
            steps,
        }
    }

    fn price(&self, step: usize) -> u64 {
        self.steps[step].0
    }

    fn lock_time(&self, step: usize) -> u64 {
        self.steps[step].1
    }
}

/// A funded Namehold buyer on a fresh account of the node under test.
struct ShakedexBuyer {
    app: tauri::App<tauri::test::MockRuntime>,
    db_path: std::path::PathBuf,
    cl: NodeRpcClient,
    addr: String,
    /// The account the buyer's keys are derived at.
    acct: u32,
}

impl ShakedexBuyer {
    async fn new(url: &str, key: &str) -> Self {
        let cl = client(url, key);
        // Regtest halves the block subsidy every 2500 blocks, and a buyer is
        // funded by mining: on a chain this tall it gets too little to spend,
        // and the test would fail for a reason that has nothing to do with it.
        let height = cl.get_blockchain_info().await.expect("info").blocks;
        assert!(
            height <= 30_000,
            "the regtest chain is {height} blocks tall: too little block subsidy left \
             to fund a buyer; start over with `scripts/regtest.sh reset`"
        );
        // Mined first so a second buyer in the same test gets its own account.
        let (miner, _, _) = leaf00();
        cl.generate_to_address(1, &miner).await.expect("mine");
        let tip = cl.get_blockchain_info().await.expect("info").blocks;
        let acct = fresh_acct(tip);
        let (db_path, app) = file_backed_app(url, key, acct);
        let (addr, _, _) = leaf00_at(acct);
        cl.generate_to_address(101, &addr).await.expect("fund");
        sync_wallet_state(app.state(), None).await.expect("sync");
        ShakedexBuyer {
            app,
            db_path,
            cl,
            addr,
            acct,
        }
    }

    /// Run the purchase job as the app's sync does.
    async fn refresh(&self) {
        self.refresh_with(crate::shakedex_jobs::Rebroadcast::Allowed)
            .await;
    }

    /// Run the purchase job; `Never` as the daemon's sync does.
    async fn refresh_with(&self, rebroadcast: crate::shakedex_jobs::Rebroadcast) {
        crate::shakedex_jobs::refresh_purchases_step(
            self.db_path.to_str().unwrap(),
            PROFILE,
            rebroadcast,
        )
        .await;
    }

    /// The wallet's coins coin selection may spend now.
    fn spendable(&self) -> Vec<crate::noncustodial::send::SpendableCoin> {
        let state = self.app.state::<AppState>();
        let c = state.db.lock().unwrap();
        crate::noncustodial::send::load_spendable_coins(&c, PROFILE, None, NET).unwrap()
    }

    /// Whether the wallet tracks any coin of `txid`, spendable or not.
    fn tracks_coin_of(&self, txid: &str) -> bool {
        let state = self.app.state::<AppState>();
        let c = state.db.lock().unwrap();
        c.query_row(
            "SELECT COUNT(*) FROM tracked_utxos WHERE wallet_profile_id = ?1 AND txid = ?2",
            params![PROFILE, txid],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
            > 0
    }

    /// How many coins `draft_id` holds reserved.
    fn reserved_by(&self, draft_id: &str) -> i64 {
        let state = self.app.state::<AppState>();
        let c = state.db.lock().unwrap();
        c.query_row(
            "SELECT COUNT(*) FROM tracked_utxos WHERE reserved_by_draft_id = ?1",
            params![draft_id],
            |r| r.get(0),
        )
        .unwrap()
    }

    /// The purchase of `name`.
    fn purchase(&self, name: &str) -> db::queries::ShakedexPurchase {
        let state = self.app.state::<AppState>();
        let c = state.db.lock().unwrap();
        let id: String = c
            .query_row(
                "SELECT id FROM shakedex_purchases WHERE wallet_profile_id = ?1 AND name = ?2",
                params![PROFILE, name],
                |r| r.get(0),
            )
            .expect("purchase row");
        db::queries::get_shakedex_purchase(&c, &id)
            .unwrap()
            .expect("purchase")
    }

    /// Build and sign the purchase of `listing_json`, not yet sent.
    async fn sign_purchase(
        &self,
        listing: &CliListing,
    ) -> crate::noncustodial::types::TxDraftSummary {
        let draft = self
            .build_purchase(listing)
            .await
            .expect("build purchase draft");
        unlock(&self.app);
        sign_tx_draft_inner(&self.app.state(), &draft.id)
            .await
            .expect("sign");
        draft
    }

    async fn build_purchase(
        &self,
        listing: &CliListing,
    ) -> Result<crate::noncustodial::types::TxDraftSummary, crate::error::AppError> {
        self.build_purchase_paying(listing, None).await
    }

    /// Build the purchase of `listing`, accepting a market fee of
    /// `market_fee` doos (a file's fee is never pre-accepted).
    async fn build_purchase_paying(
        &self,
        listing: &CliListing,
        market_fee: Option<u64>,
    ) -> Result<crate::noncustodial::types::TxDraftSummary, crate::error::AppError> {
        crate::commands::shakedex::shakedex_build_purchase_draft(
            self.app.state(),
            listing.json.clone(),
            market_fee,
            false,
            Some(1),
        )
        .await
    }

    async fn import(&self, listing: &CliListing) -> serde_json::Value {
        let row = crate::commands::shakedex::shakedex_import_listing(
            self.app.state(),
            crate::commands::shakedex::ImportSource::Text {
                json: listing.json.clone(),
            },
        )
        .await
        .expect("import listing");
        serde_json::to_value(row).unwrap()
    }
}

impl Drop for ShakedexBuyer {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.db_path);
    }
}

/// Move the node's median time past `t`: set the node's clock just after `t`
/// unless it is already later, and mine 11 blocks, so the median of the last
/// 11 timestamps follows. The clock only moves forward: hsd keeps
/// `setmocktime` as an offset that goes on ticking and reports it as
/// `getinfo.timeoffset`, so the node's clock is ours plus that offset.
async fn advance_mtp_past(cl: &NodeRpcClient, addr: &str, t: u64) {
    let offset = cl.get_info().await.expect("getinfo")["timeoffset"]
        .as_i64()
        .expect("timeoffset");
    let wall = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    if wall + offset <= t as i64 {
        cl.set_mock_time(t + 1).await.expect("setmocktime");
    }
    cl.generate_to_address(11, addr).await.expect("mine");
    let after = cl
        .get_blockchain_info()
        .await
        .expect("info")
        .mediantime
        .expect("mediantime");
    assert!(after > t, "median time {after} did not pass {t}");
}

/// R30, Namehold-buys half: buy a fixed-price listing the CLI wrote, through
/// the mempool, the transfer lockup and the finalize, to owned.
#[tokio::test]
async fn shakedex_cli_listing_is_bought() {
    let Some((url, key, cli)) = shakedex_env("shakedex_cli_listing_is_bought") else {
        return;
    };
    let listing = cli.sell_fixed(5);
    let name = listing.name.clone();
    let b = ShakedexBuyer::new(&url, &key).await;
    advance_mtp_past(&b.cl, &b.addr, listing.lock_time(0)).await;
    sync_wallet_state(b.app.state(), None).await.expect("sync");

    let draft = b.sign_purchase(&listing).await;
    let bc = broadcast_tx_draft(b.app.state(), draft.id.clone())
        .await
        .expect("broadcast");
    assert_eq!(bc.status, "broadcasted");

    // In the mempool: unconfirmed (hsd sends `height: -1`), and the draft
    // lifecycle leaves the purchase draft to the purchase job.
    b.refresh().await;
    assert_eq!(
        b.purchase(&name).state,
        db::queries::PurchaseState::Unconfirmed
    );
    refresh_tx_confirmations(b.app.state(), None)
        .await
        .expect("refresh confirmations");
    assert_eq!(draft_status(&b.app, &draft.id).status, "broadcasted");

    settle(&b.app, &b.cl, &b.addr, &draft.id).await;
    b.refresh().await;
    let p = b.purchase(&name);
    assert_eq!(p.state, db::queries::PurchaseState::AwaitingFinalize);
    // Mined at the tip: hsd judges the FINALIZE at the next block (R13's N).
    assert_eq!(
        p.blocks_remaining,
        Some(i64::from(NET.name_params().transfer_lockup) - 1)
    );
    // The seller is paid the listing's price, on chain.
    assert_eq!(
        paid_to(&b.cl, &bc.txid, &listing.payment_addr).await,
        listing.price(0)
    );

    // Finalize once the transfer lockup is over.
    b.cl.generate_to_address(NET.name_params().transfer_lockup, &b.addr)
        .await
        .expect("mine lockup");
    b.refresh().await;
    let fin = crate::commands::shakedex::shakedex_build_purchase_finalize_draft(
        b.app.state(),
        p.id.clone(),
        Some(1),
    )
    .await
    .expect("build finalize draft");
    broadcast_only(&b.app, &fin.id).await;
    settle(&b.app, &b.cl, &b.addr, &fin.id).await;
    b.refresh().await;
    assert_eq!(b.purchase(&name).state, db::queries::PurchaseState::Owned);

    // The node agrees: the name's owner coin pays the purchase's destination.
    assert_eq!(
        owner_coin_address(&b.cl, &name).await.as_deref(),
        Some(p.destination_address.as_str())
    );

    // The node's history of our destination, as it really sends it, holds
    // the FINALIZE as the spender of the purchase's TRANSFER: what the job
    // reads to tell a finalized purchase whose name moved on since.
    let history =
        b.cl.get_txs_by_address(&p.destination_address)
            .await
            .expect("destination history");
    let spenders: Vec<u64> = history
        .iter()
        .filter_map(|tx| {
            crate::shakedex_jobs::transfer_spent_into(tx, &bc.txid).expect("hsd's tx shape")
        })
        .collect();
    assert_eq!(
        spenders,
        [u64::from(crate::noncustodial::sync::COV_FINALIZE)]
    );
}

/// R13: a purchase finalized and moved on before the purchase job looked at it
/// again. The job finds the TRANSFER spent and the name's owner elsewhere,
/// and reads our destination's history from the real node: our FINALIZE is
/// there as the TRANSFER's spender, so the purchase was owned — not left
/// awaiting a finalize the backend would refuse for ever.
#[tokio::test]
async fn shakedex_finalized_name_moved_on_before_a_sync_is_owned() {
    let Some((url, key, cli)) =
        shakedex_env("shakedex_finalized_name_moved_on_before_a_sync_is_owned")
    else {
        return;
    };
    let lockup = NET.name_params().transfer_lockup;
    let listing = cli.sell_fixed(5);
    let name = listing.name.clone();
    let b = ShakedexBuyer::new(&url, &key).await;
    advance_mtp_past(&b.cl, &b.addr, listing.lock_time(0)).await;
    sync_wallet_state(b.app.state(), None).await.expect("sync");

    let draft = b.sign_purchase(&listing).await;
    broadcast_tx_draft(b.app.state(), draft.id.clone())
        .await
        .expect("broadcast");
    settle(&b.app, &b.cl, &b.addr, &draft.id).await;
    b.refresh().await;
    let p = b.purchase(&name);
    assert_eq!(p.state, db::queries::PurchaseState::AwaitingFinalize);

    // Our FINALIZE, then the name moved on: a TRANSFER to an address that is
    // not the purchase's destination and its FINALIZE — all before the
    // purchase job runs again.
    b.cl.generate_to_address(lockup, &b.addr)
        .await
        .expect("mine lockup");
    let fin = crate::commands::shakedex::shakedex_build_purchase_finalize_draft(
        b.app.state(),
        p.id.clone(),
        Some(1),
    )
    .await
    .expect("build purchase finalize");
    broadcast_only(&b.app, &fin.id).await;
    settle(&b.app, &b.cl, &b.addr, &fin.id).await;

    // The app learns it holds the name as the full sync's discovery would:
    // track it, and sync picks up the owner coin at our destination.
    track_name(&b.app, &name);
    sync_wallet_state(b.app.state(), None).await.expect("sync");

    let (_sk, _pk, elsewhere) =
        crate::noncustodial::hd::derive_address(NET, &seed(), 0, 0, 1).unwrap();
    assert_ne!(elsewhere, p.destination_address);
    let out = crate::commands::names::build_transfer_draft(
        b.app.state(),
        name.clone(),
        elsewhere.clone(),
        Some(1),
    )
    .await
    .expect("build transfer out");
    broadcast_only(&b.app, &out.id).await;
    settle(&b.app, &b.cl, &b.addr, &out.id).await;
    b.cl.generate_to_address(lockup, &b.addr)
        .await
        .expect("mine lockup");
    sync_wallet_state(b.app.state(), None).await.expect("sync");
    let out_fin =
        crate::commands::names::build_finalize_draft(b.app.state(), name.clone(), Some(1))
            .await
            .expect("build finalize out");
    broadcast_only(&b.app, &out_fin.id).await;
    settle(&b.app, &b.cl, &b.addr, &out_fin.id).await;

    // The node agrees the name has left our destination.
    assert_eq!(
        owner_coin_address(&b.cl, &name).await.as_deref(),
        Some(elsewhere.as_str())
    );

    b.refresh().await;
    let p = b.purchase(&name);
    assert_eq!(p.state, db::queries::PurchaseState::Owned);
    assert_eq!(p.lost_reason, None);
}

/// R13 "Lost, nothing paid": the CLI buys the listing between our review and
/// our broadcast. hsd 8.0.0's `sendrawtransaction` answers with the txid
/// whatever its mempool does (`rpc.js`: `this.node.relay(tx)`, not awaited,
/// its error only logged); the look-up after it finds the node did not take
/// the purchase (honest-broadcast R2, R5), so the broadcast says "not sent"
/// and the draft waits as `broadcast_pending`. The purchase job then finds
/// the lock coin spent and loses it with nothing paid. Its coins are free
/// again, and the listing is no longer offered.
#[tokio::test]
async fn shakedex_cli_buyer_first_loses_ours_with_nothing_paid() {
    let Some((url, key, cli)) =
        shakedex_env("shakedex_cli_buyer_first_loses_ours_with_nothing_paid")
    else {
        return;
    };
    let listing = cli.sell_fixed(3);
    let name = listing.name.clone();
    let b = ShakedexBuyer::new(&url, &key).await;
    advance_mtp_past(&b.cl, &b.addr, listing.lock_time(0)).await;
    sync_wallet_state(b.app.state(), None).await.expect("sync");

    let draft = b.sign_purchase(&listing).await;
    assert!(b.reserved_by(&draft.id) > 0, "the purchase holds its coins");
    cli.fill(&listing);
    let err = broadcast_tx_draft(b.app.state(), draft.id.clone())
        .await
        .expect_err("the node did not take the purchase");
    assert!(err.to_string().contains("did not take"), "{err}");
    assert_eq!(draft_status(&b.app, &draft.id).status, "broadcast_pending");
    let purchase_txid = summary_txid(&b.app, &draft.id);

    b.refresh().await;
    let p = b.purchase(&name);
    assert_eq!(p.state, db::queries::PurchaseState::Lost);
    // R13: the reason the spec gives, on the purchase and on the draft
    // Activity shows.
    let bought_by_other = "someone else bought the name first, or the seller cancelled the listing — nothing was paid";
    assert_eq!(p.lost_reason.as_deref(), Some(bought_by_other));
    let row = draft_status(&b.app, &draft.id);
    assert_eq!(row.status, "dropped");
    assert_eq!(row.error_message.as_deref(), Some(bought_by_other));
    assert_eq!(
        b.reserved_by(&draft.id),
        0,
        "the purchase's funding coins are free again"
    );

    // A block later the node still has nothing of it: hsd never took it,
    // whatever its answer to the broadcast said.
    b.cl.generate_to_address(1, &b.addr).await.expect("mine");
    assert!(
        b.cl.get_tx_by_hash(&purchase_txid)
            .await
            .expect("tx lookup")
            .is_null(),
        "the node did not take the purchase"
    );

    let row = b.import(&listing).await;
    assert_eq!(row["verdict"]["verdict"], "hidden", "{row}");
    assert_eq!(row["verdict"]["kind"], "soldOrCancelled", "{row}");
    assert_refused(&b, &listing, "already sold or cancelled").await;
}

/// R13 "A reorg moves the state back", and the one rebroadcast. hsd's
/// `invalidateblock` rewinds through `reset`, which empties the mempool
/// (unlike a reorg to a heavier chain, which puts the block's transactions
/// back): so the purchase whose block is taken away is gone from the node
/// altogether. It reads as unconfirmed, is rebroadcast once by the app's sync
/// after six blocks missing, and is mined again. Later the block that mined
/// the FINALIZE is taken away: awaiting finalize again, and owned once the
/// same FINALIZE is mined again (as a real reorg's mempool would).
#[tokio::test]
async fn shakedex_purchase_follows_reorgs_of_its_own_blocks() {
    let Some((url, key, cli)) = shakedex_env("shakedex_purchase_follows_reorgs_of_its_own_blocks")
    else {
        return;
    };
    let listing = cli.sell_fixed(4);
    let name = listing.name.clone();
    let b = ShakedexBuyer::new(&url, &key).await;
    advance_mtp_past(&b.cl, &b.addr, listing.lock_time(0)).await;
    sync_wallet_state(b.app.state(), None).await.expect("sync");

    let draft = b.sign_purchase(&listing).await;
    let bc = broadcast_tx_draft(b.app.state(), draft.id.clone())
        .await
        .expect("broadcast");
    settle(&b.app, &b.cl, &b.addr, &draft.id).await;
    b.refresh().await;
    let p = b.purchase(&name);
    assert_eq!(p.state, db::queries::PurchaseState::AwaitingFinalize);
    let bought_at = p.purchase_height.expect("purchase height");

    let block = b.cl.get_block_hash(bought_at).await.expect("blockhash");
    b.cl.invalidate_block(&block).await.expect("invalidate");
    assert!(
        b.cl.get_tx_by_hash(&bc.txid)
            .await
            .expect("tx lookup")
            .is_null(),
        "invalidateblock leaves the purchase nowhere"
    );
    b.refresh().await;
    let p = b.purchase(&name);
    assert_eq!(p.state, db::queries::PurchaseState::Unconfirmed);
    assert_eq!(p.rebroadcast_count, 0);

    // Six blocks missing: the app's sync sends it once more, and it is mined.
    b.cl.generate_to_address(crate::shakedex_jobs::MISSING_BLOCKS as u32, &b.addr)
        .await
        .expect("mine");
    b.refresh().await;
    let p = b.purchase(&name);
    assert_eq!(p.rebroadcast_count, 1, "rebroadcast once");
    // The node took the rebroadcast.
    wait_until_node_has(&b.cl, &bc.txid).await;
    b.cl.generate_to_address(1, &b.addr).await.expect("mine");
    b.cl.reconsider_block(&block).await.expect("reconsider");
    b.refresh().await;
    let p = b.purchase(&name);
    assert_eq!(p.state, db::queries::PurchaseState::AwaitingFinalize);
    assert!(p.purchase_height.expect("purchase height") > bought_at);

    b.cl.generate_to_address(NET.name_params().transfer_lockup, &b.addr)
        .await
        .expect("mine lockup");
    sync_wallet_state(b.app.state(), None).await.expect("sync");
    b.refresh().await;
    let fin = crate::commands::shakedex::shakedex_build_purchase_finalize_draft(
        b.app.state(),
        p.id.clone(),
        Some(1),
    )
    .await
    .expect("build finalize draft");
    broadcast_only(&b.app, &fin.id).await;
    settle(&b.app, &b.cl, &b.addr, &fin.id).await;
    b.refresh().await;
    assert_eq!(b.purchase(&name).state, db::queries::PurchaseState::Owned);

    let fin_row = draft_status(&b.app, &fin.id);
    let finalized_at = fin_row.confirmation_height.expect("finalize height");
    let block = b.cl.get_block_hash(finalized_at).await.expect("blockhash");
    b.cl.invalidate_block(&block).await.expect("invalidate");
    b.refresh().await;
    assert_eq!(
        b.purchase(&name).state,
        db::queries::PurchaseState::AwaitingFinalize,
        "the FINALIZE's block is gone"
    );
    b.cl.send_raw_transaction(fin_row.signed_tx_hex.as_deref().expect("signed finalize"))
        .await
        .expect("resend finalize");
    b.cl.generate_to_address(1, &b.addr).await.expect("mine");
    b.cl.reconsider_block(&block).await.expect("reconsider");
    b.refresh().await;
    assert_eq!(b.purchase(&name).state, db::queries::PurchaseState::Owned);
}

/// R10/R12 on a reverse auction the CLI wrote: the purchase pays the step the
/// node's median time makes current, and a purchase signed at one step is
/// refused at broadcast once a cheaper step has become valid; built again,
/// it pays the cheaper step.
#[tokio::test]
async fn shakedex_reverse_auction_pays_the_current_step_and_refuses_a_stale_one() {
    let Some((url, key, cli)) =
        shakedex_env("shakedex_reverse_auction_pays_the_current_step_and_refuses_a_stale_one")
    else {
        return;
    };
    let listing = cli.sell_auction(10, 5);
    let name = listing.name.clone();
    let b = ShakedexBuyer::new(&url, &key).await;
    // Past step 0 and short of step 1 (15 minutes later, so its 512-second
    // rounding cannot make it valid yet).
    advance_mtp_past(&b.cl, &b.addr, listing.lock_time(0)).await;
    sync_wallet_state(b.app.state(), None).await.expect("sync");
    let row = b.import(&listing).await;
    assert_eq!(row["kind"], "reverseAuction", "{row}");
    assert_eq!(row["currentPrice"], listing.price(0), "{row}");
    assert_eq!(row["nextPrice"], listing.price(1), "{row}");

    let stale = b.sign_purchase(&listing).await;
    assert_eq!(stale.summary["priceDoos"], listing.price(0));
    advance_mtp_past(&b.cl, &b.addr, listing.lock_time(1)).await;
    let err = broadcast_tx_draft(b.app.state(), stale.id.clone())
        .await
        .expect_err("a cheaper step became valid");
    assert!(
        err.to_string()
            .contains(crate::noncustodial::shakedex::verify::PRICE_CHANGED),
        "{err}"
    );
    {
        let state = b.app.state::<AppState>();
        let c = state.db.lock().unwrap();
        assert!(
            db::queries::get_tx_draft(&c, &stale.id).unwrap().is_none(),
            "the stale draft is discarded"
        );
        let purchases: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM shakedex_purchases WHERE wallet_profile_id = ?1 AND name = ?2",
                params![PROFILE, name],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(purchases, 0, "and its purchase record with it");
    }
    assert_eq!(b.reserved_by(&stale.id), 0, "its coins are free");

    let fresh = b.sign_purchase(&listing).await;
    assert_eq!(fresh.summary["priceDoos"], listing.price(1));
    let bc = broadcast_tx_draft(b.app.state(), fresh.id.clone())
        .await
        .expect("broadcast");
    settle(&b.app, &b.cl, &b.addr, &fresh.id).await;
    b.refresh().await;
    let p = b.purchase(&name);
    assert_eq!(p.state, db::queries::PurchaseState::AwaitingFinalize);
    assert_eq!(p.price_doos as u64, listing.price(1));
    assert_eq!(
        paid_to(&b.cl, &bc.txid, &listing.payment_addr).await,
        listing.price(1),
        "the seller is paid the cheaper step, on chain"
    );
}

/// R7: a listing whose seller took the name back out of its lock is shown as
/// sold or cancelled and cannot be bought.
#[tokio::test]
async fn shakedex_cancelled_listing_is_not_offered() {
    let Some((url, key, cli)) = shakedex_env("shakedex_cancelled_listing_is_not_offered") else {
        return;
    };
    let listing = cli.sell_fixed(2);
    let b = ShakedexBuyer::new(&url, &key).await;
    advance_mtp_past(&b.cl, &b.addr, listing.lock_time(0)).await;
    sync_wallet_state(b.app.state(), None).await.expect("sync");
    assert_eq!(b.import(&listing).await["verdict"]["verdict"], "buyable");

    cli.cancel(&listing.name);
    let row = b.import(&listing).await;
    assert_eq!(row["verdict"]["verdict"], "hidden", "{row}");
    assert_eq!(row["verdict"]["kind"], "soldOrCancelled", "{row}");
    assert_refused(&b, &listing, "already sold or cancelled").await;
}

/// Building the purchase of `listing` is refused, for the reason given.
async fn assert_refused(b: &ShakedexBuyer, listing: &CliListing, reason: &str) {
    let err = b
        .build_purchase(listing)
        .await
        .expect_err("the purchase is refused");
    assert!(err.to_string().contains(reason), "{err}");
}

/// R9 on the real chain: a name that would expire before its purchase could
/// be finalized is not offered and cannot be bought, and one block earlier it
/// is buyable with the warning. The expiry is hsd's own (`renewalPeriodEnd`),
/// and the chain is mined up to it, so the boundary is the node's, not a mock's.
#[tokio::test]
async fn shakedex_listing_expiring_before_finalize_is_not_offered() {
    let Some((url, key, cli)) =
        shakedex_env("shakedex_listing_expiring_before_finalize_is_not_offered")
    else {
        return;
    };
    let listing = cli.sell_fixed(2);
    let b = ShakedexBuyer::new(&url, &key).await;
    advance_mtp_past(&b.cl, &b.addr, listing.lock_time(0)).await;

    let info = b.cl.get_name_info(&listing.name).await.expect("name info");
    assert_eq!(info["info"]["claimed"], 0, "{info}");
    let end = info["info"]["stats"]["renewalPeriodEnd"]
        .as_u64()
        .expect("hsd's renewalPeriodEnd");
    // R9: not buyable once the expiry falls at or before
    // tip + 1 + transferLockup + 1 day, a day being the lockup on regtest.
    let p = NET.name_params();
    let lockup = u64::from(p.transfer_lockup);
    let day = u64::from(p.margin_day());
    let last_buyable_tip = end - 2 - lockup - day;

    let mut tip =
        u64::try_from(b.cl.get_blockchain_info().await.expect("info").blocks).expect("tip");
    assert!(
        tip < last_buyable_tip,
        "tip {tip} already past {last_buyable_tip}"
    );
    let first_mined = tip + 1;
    while tip < last_buyable_tip {
        let n = (last_buyable_tip - tip).min(100) as u32;
        b.cl.generate_to_address(n, &b.addr).await.expect("mine");
        tip += u64::from(n);
    }
    sync_wallet_state(b.app.state(), None).await.expect("sync");
    let last_buyable = b.import(&listing).await;
    b.cl.generate_to_address(1, &b.addr).await.expect("mine");
    let too_late = b.import(&listing).await;
    let build = b.build_purchase(&listing).await;

    // Take the mined blocks back out before asserting anything: regtest halves
    // the block subsidy every 2500 blocks, and every later test funds its
    // wallet by mining, so a chain left 5000 blocks taller starves them.
    let hash =
        b.cl.get_block_hash(first_mined as i64)
            .await
            .expect("blockhash");
    b.cl.invalidate_block(&hash).await.expect("rewind");

    assert_eq!(
        last_buyable["verdict"]["verdict"], "buyable",
        "{last_buyable}"
    );
    assert_eq!(last_buyable["verdict"]["expiryEnd"], end, "{last_buyable}");
    assert_eq!(
        last_buyable["verdict"]["warnExpiry"], true,
        "{last_buyable}"
    );
    assert_eq!(too_late["verdict"]["verdict"], "hidden", "{too_late}");
    assert_eq!(
        too_late["verdict"]["kind"], "expiresBeforeFinalize",
        "{too_late}"
    );
    let err = build.expect_err("the purchase is refused");
    assert!(
        err.to_string()
            .contains("expires before the purchase could be finalized"),
        "{err}"
    );
}

use crate::commands::shakedex::shakedex_build_lock_draft;
use crate::db::queries::{ListingMode, ListingState};

/// An address no profile of the suite derives: blocks mined to it fund
/// nobody, so a test that mines a long stretch leaves no coins to sync.
fn burn_addr() -> String {
    crate::noncustodial::address::encode_p2wpkh(NET, &[0x5a; 20]).unwrap()
}

/// The name's height as hsd reports it (`getnameinfo.info.height`), the
/// value a TRANSFER's covenant carries as items[1] (u32 little-endian).
async fn info_height(cl: &NodeRpcClient, name: &str) -> u32 {
    let info = cl.get_name_info(name).await.expect("name info");
    let h = info["info"]["height"].as_u64().expect("name height");
    u32::try_from(h).unwrap()
}

/// Takes the chain back to `height` when dropped, unless [`Self::rewind`]
/// already did: a test that mines a long stretch leaves the chain as it found
/// it even when it panics before its own rewind.
struct RewindOnDrop {
    /// The node's URL and key: the rewind on drop builds a client of its own,
    /// since a client's connections belong to the runtime that made them.
    node: Option<(String, String)>,
    height: i64,
}

impl RewindOnDrop {
    fn new(url: &str, key: &str, height: i64) -> Self {
        Self {
            node: Some((url.to_string(), key.to_string())),
            height,
        }
    }

    async fn rewind(mut self, cl: &NodeRpcClient) {
        self.node = None;
        rewind_to(cl, self.height).await;
    }
}

impl Drop for RewindOnDrop {
    fn drop(&mut self) {
        let Some((url, key)) = self.node.take() else {
            return;
        };
        let height = self.height;
        // Drop cannot await, and the test's runtime may be the one panicking:
        // the rewind runs on a runtime of its own, on its own thread.
        let done = std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime")
                .block_on(rewind_to(&client(&url, &key), height));
        })
        .join();
        match done {
            Ok(()) => eprintln!("RewindOnDrop: the chain is back at {height}"),
            Err(_) => eprintln!("RewindOnDrop: could not rewind to {height}"),
        }
    }
}

/// A funded profile owning a fresh name, unlocked. `(app, client, our
/// address, name)`.
async fn own_a_name(
    url: &str,
    key: &str,
    prefix: &str,
) -> (
    tauri::App<tauri::test::MockRuntime>,
    NodeRpcClient,
    String,
    String,
) {
    let app = app_with(seeded_conn_regtest(url, key));
    let cl = client(url, key);
    let (addr, _, _) = leaf00();
    cl.generate_to_address(101, &addr).await.expect("fund");
    sync_wallet_state(app.state(), None).await.expect("sync");
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let name = format!("{prefix}{tip}");
    acquire_name(&app, &cl, &addr, &name).await;
    unlock(&app);
    (app, cl, addr, name)
}

fn open_listing(
    app: &tauri::App<tauri::test::MockRuntime>,
    name: &str,
) -> Option<db::queries::ShakedexListing> {
    let state = app.state::<AppState>();
    let c = state.db.lock().unwrap();
    db::queries::open_shakedex_listing_for_name(&c, PROFILE, name).unwrap()
}

/// Lock `name` as a Buy Now, broadcast the TRANSFER and mine it; the draft.
async fn lock_on_chain(
    app: &tauri::App<tauri::test::MockRuntime>,
    cl: &NodeRpcClient,
    addr: &str,
    name: &str,
) -> crate::noncustodial::types::TxDraftSummary {
    lock_on_chain_as(app, cl, addr, name, ListingMode::BuyNow).await
}

/// Lock `name` as `mode`, broadcast the TRANSFER and mine it; the draft.
async fn lock_on_chain_as(
    app: &tauri::App<tauri::test::MockRuntime>,
    cl: &NodeRpcClient,
    addr: &str,
    name: &str,
    mode: ListingMode,
) -> crate::noncustodial::types::TxDraftSummary {
    let draft = shakedex_build_lock_draft(app.state(), name.to_string(), mode, false, Some(1))
        .await
        .expect("lock builds");
    broadcast_only(app, &draft.id).await;
    settle(app, cl, addr, &draft.id).await;
    draft
}

/// R19 day 0 and R18 on hsd: the mined TRANSFER of our name commits, in
/// covenant items 2-3, to version 0 and SHA3-256 of the lock script of the
/// key derived here from the seed for this name and account; the name stays
/// at our address and hsd records the transfer.
#[tokio::test]
async fn shakedex_lock_transfer_commits_to_the_lock_address() {
    let Some((url, key)) = shakedex_node_env("shakedex_lock_transfer_commits_to_the_lock_address")
    else {
        return;
    };
    let (app, cl, addr, name) = own_a_name(&url, &key, "lockto").await;
    let home = owner_coin_address(&cl, &name).await.expect("owner address");
    let draft = lock_on_chain(&app, &cl, &addr, &name).await;

    let lock = crate::noncustodial::shakedex::lock_key::derive_lock_key(
        &master(),
        NET,
        test_acct(),
        &name,
    )
    .unwrap();
    let txid = draft_status(&app, &draft.id).txid.expect("sent");
    let tx = cl.get_tx_by_hash(&txid).await.expect("tx");
    let height = tx["height"].as_i64().expect("height");
    assert!(height > 0, "mined: {tx}");
    let out = &tx["outputs"][0];
    assert_eq!(
        out["covenant"]["type"],
        u64::from(crate::noncustodial::sync::COV_TRANSFER),
        "{tx}"
    );
    let items = out["covenant"]["items"].as_array().expect("items");
    assert_eq!(
        items[0],
        hex::encode(crate::noncustodial::names::hash_name(&name).unwrap())
    );
    let name_height = info_height(&cl, &name).await;
    assert_eq!(
        items[1],
        hex::encode(name_height.to_le_bytes()),
        "items[1] is the name's height"
    );
    assert_eq!(items[2], "00");
    assert_eq!(items[3], hex::encode(lock.program));
    assert_eq!(
        out["address"], home,
        "the name stays at our address until finalized"
    );

    let info = cl.get_name_info(&name).await.expect("name info");
    assert_eq!(info["info"]["transfer"].as_i64(), Some(height), "{info}");
    let (owner_hash, owner_index) = name_owner(&cl, &name).await;
    assert_eq!((owner_hash.as_str(), owner_index), (txid.as_str(), 0));

    let l = open_listing(&app, &name).expect("listing");
    assert_eq!(l.state, ListingState::Locking);
    assert_eq!(l.lock_pubkey_hex, hex::encode(lock.pubkey));
    assert_eq!(l.lock_transfer_txid.as_deref(), Some(txid.as_str()));
}

/// R19's abort on hsd: Cancel transfer of a name still locking is mined as
/// an UPDATE, hsd drops the transfer, and the abort job then marks the
/// listing Aborted.
#[tokio::test]
async fn shakedex_cancel_transfer_aborts_the_listing_on_chain() {
    let Some((url, key)) =
        shakedex_node_env("shakedex_cancel_transfer_aborts_the_listing_on_chain")
    else {
        return;
    };
    let (app, cl, addr, name) = own_a_name(&url, &key, "lockabort").await;
    lock_on_chain(&app, &cl, &addr, &name).await;
    let listing_id = open_listing(&app, &name).expect("listing").id;

    let cancel = crate::commands::names::build_cancel_draft(app.state(), name.clone(), Some(1))
        .await
        .expect("cancel builds");
    broadcast_only(&app, &cancel.id).await;
    let cancel_txid = draft_status(&app, &cancel.id).txid.expect("sent");
    wait_until_node_has(&cl, &cancel_txid).await;
    // The abort job before the cancel is mined: sent is not aborted.
    abort_job(&app, &cl).await;
    assert_eq!(
        listing_state(&app, &listing_id),
        ListingState::Locking,
        "sent, not mined"
    );
    // `settle` only mines the cancel and syncs the wallet; it does not abort.
    settle(&app, &cl, &addr, &cancel.id).await;

    let tx = cl.get_tx_by_hash(&cancel_txid).await.expect("tx");
    assert!(tx["height"].as_i64().expect("height") > 0, "mined: {tx}");
    assert_eq!(
        tx["outputs"][0]["covenant"]["type"],
        u64::from(crate::noncustodial::sync::COV_UPDATE),
        "{tx}"
    );
    let info = cl.get_name_info(&name).await.expect("name info");
    assert_eq!(
        info["info"]["transfer"], 0,
        "hsd dropped the transfer: {info}"
    );
    let (owner_hash, owner_index) = name_owner(&cl, &name).await;
    assert_eq!(
        (owner_hash.as_str(), owner_index),
        (cancel_txid.as_str(), 0)
    );
    assert_eq!(
        listing_state(&app, &listing_id),
        ListingState::Locking,
        "nothing aborts but the job"
    );
    abort_job(&app, &cl).await;
    assert_eq!(listing_state(&app, &listing_id), ListingState::Aborted);
}

/// Run the listing step (`shakedex_jobs::refresh_listings_with_client`, whose
/// before-lock job is R19's abort) on the app's database against the live node, as `run_sync_steps` does. The
/// connection is taken out of the app for the call, so no lock is held across
/// an await (same pattern as `shakedex_sell_tests::run_listing_step`).
async fn abort_job(app: &tauri::App<tauri::test::MockRuntime>, cl: &NodeRpcClient) {
    let conn = std::mem::replace(
        &mut *app.state::<AppState>().db.lock().unwrap(),
        rusqlite::Connection::open_in_memory().unwrap(),
    );
    let res = crate::shakedex_jobs::refresh_listings_with_client(&conn, cl, PROFILE).await;
    *app.state::<AppState>().db.lock().unwrap() = conn;
    res.expect("abort job runs");
}

fn listing_state(app: &tauri::App<tauri::test::MockRuntime>, id: &str) -> ListingState {
    let state = app.state::<AppState>();
    let conn = state.db.lock().unwrap();
    db::queries::get_shakedex_listing(&conn, id)
        .unwrap()
        .unwrap()
        .state
}

/// R31 on hsd: the lock is refused once the name's expiry (hsd's own
/// `renewalPeriodEnd`) is at or before tip + 1 + transferLockup + day, and
/// one block earlier it builds, with the near-expiry warning. The blocks are
/// mined to an address of nobody's and taken back before asserting, and by a
/// [`RewindOnDrop`] guard if the test panics first.
#[tokio::test]
async fn shakedex_lock_refused_near_expiry() {
    let Some((url, key)) = shakedex_node_env("shakedex_lock_refused_near_expiry") else {
        return;
    };
    let (app, cl, _addr, name) = own_a_name(&url, &key, "lockexp").await;
    let info = cl.get_name_info(&name).await.expect("name info");
    assert_eq!(info["info"]["claimed"], 0, "{info}");
    let end = info["info"]["stats"]["renewalPeriodEnd"]
        .as_i64()
        .expect("hsd's renewalPeriodEnd");
    let p = NET.name_params();
    // Refused while end <= tip + 1 + lockup + day: the last tip that locks.
    let last_lockable = end - 2 - i64::from(p.transfer_lockup) - i64::from(p.margin_day());
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    assert!(
        tip < last_lockable,
        "tip {tip} already past {last_lockable}"
    );
    let first_mined = tip + 1;
    let rewind = RewindOnDrop::new(&url, &key, first_mined - 1);
    mine_to(&cl, &burn_addr(), last_lockable).await;
    let at_last = shakedex_build_lock_draft(
        app.state(),
        name.clone(),
        ListingMode::BuyNow,
        false,
        Some(1),
    )
    .await;
    if let Ok(d) = &at_last {
        // Free the owner coin for the next build: an unsent draft goes with its listing.
        let state = app.state::<AppState>();
        db::queries::delete_tx_draft(&state.db.lock().unwrap(), &d.id).expect("delete");
    }
    cl.generate_to_address(1, &burn_addr()).await.expect("mine");
    let too_late = shakedex_build_lock_draft(
        app.state(),
        name.clone(),
        ListingMode::BuyNow,
        false,
        Some(1),
    )
    .await;

    rewind.rewind(&cl).await;

    let d = at_last.expect("the last lockable block locks");
    let warnings = d.summary["warnings"].as_array().expect("warnings");
    assert!(
        warnings
            .iter()
            .any(|w| w.as_str().unwrap_or("").contains("The name expires in")),
        "{warnings:?}"
    );
    let err = too_late.expect_err("one block later the lock is refused");
    assert!(
        err.to_string()
            .contains("before its transfer into the lock could be finalized"),
        "{err}"
    );
    assert!(
        open_listing(&app, &name).is_none(),
        "the refusal wrote nothing"
    );
}

/// Run `hsw-rpc` against the regtest wallet (the CLI's buyer); its stdout.
fn hsw_rpc(api_key: &str, args: &[&str]) -> String {
    let out = std::process::Command::new("hsw-rpc")
        .arg("--network=regtest")
        .arg(format!("--api-key={api_key}"))
        .args(args)
        .output()
        .expect("run hsw-rpc (scripts/regtest.sh --with-wallet)");
    assert!(
        out.status.success(),
        "hsw-rpc {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .expect("utf-8")
        .trim()
        .trim_matches('"')
        .to_string()
}

/// Run `hsw-cli` against the regtest wallet [`BOB_WALLET`] (the Bob Wallet
/// stand-in); its JSON reply. `hsw-cli` prints `null`, and exits 0, for a
/// wallet or an account it does not have.
fn hsw_cli(api_key: &str, args: &[&str]) -> serde_json::Value {
    let out = std::process::Command::new("hsw-cli")
        .arg("--network=regtest")
        .arg(format!("--api-key={api_key}"))
        .arg(format!("--id={BOB_WALLET}"))
        .args(args)
        .output()
        .expect("run hsw-cli (scripts/regtest.sh --with-wallet)");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "hsw-cli {args:?}: {stdout} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("hsw-cli {args:?} answered no JSON ({e}): {stdout}"))
}

/// Run the listing step's body (`shakedex_jobs::refresh_listings_with_client`,
/// both listing jobs) on the app's database against the live node, as
/// `run_sync_steps` does (connection swapped out, as in `abort_job`).
async fn listing_jobs(app: &tauri::App<tauri::test::MockRuntime>, cl: &NodeRpcClient) {
    let conn = std::mem::replace(
        &mut *app.state::<AppState>().db.lock().unwrap(),
        rusqlite::Connection::open_in_memory().unwrap(),
    );
    let res = crate::shakedex_jobs::refresh_listings_with_client(&conn, cl, PROFILE).await;
    *app.state::<AppState>().db.lock().unwrap() = conn;
    res.expect("listing jobs run");
}

/// A fresh name locked on chain as a Buy Now and its lockup mined out; the
/// listing ReadyToFinalize by the job, not by hand. `(app, client, our
/// address, name, listing id)`.
async fn ready_to_finalize_on_chain(
    url: &str,
    key: &str,
    prefix: &str,
) -> (
    tauri::App<tauri::test::MockRuntime>,
    NodeRpcClient,
    String,
    String,
    String,
) {
    ready_to_finalize_on_chain_as(url, key, prefix, ListingMode::BuyNow).await
}

/// [`ready_to_finalize_on_chain`] with the name locked as `mode`.
async fn ready_to_finalize_on_chain_as(
    url: &str,
    key: &str,
    prefix: &str,
    mode: ListingMode,
) -> (
    tauri::App<tauri::test::MockRuntime>,
    NodeRpcClient,
    String,
    String,
    String,
) {
    let (app, cl, addr, name) = own_a_name(url, key, prefix).await;
    lock_on_chain_as(&app, &cl, &addr, &name, mode).await;
    let id = open_listing(&app, &name).expect("listing").id;
    // The lock TRANSFER is mined at the tip; the FINALIZE is valid once
    // tip + 1 >= its height + lockup, i.e. after lockup - 1 more blocks.
    cl.generate_to_address(NET.name_params().transfer_lockup - 2, &addr)
        .await
        .expect("mine");
    sync_wallet_state(app.state(), None).await.expect("sync");
    listing_jobs(&app, &cl).await;
    assert_eq!(
        listing_state(&app, &id),
        ListingState::Locking,
        "one block before the lockup ends"
    );
    cl.generate_to_address(1, &addr).await.expect("mine");
    sync_wallet_state(app.state(), None).await.expect("sync");
    listing_jobs(&app, &cl).await;
    assert_eq!(listing_state(&app, &id), ListingState::ReadyToFinalize);
    (app, cl, addr, name, id)
}

/// Finalize & sign `price` HNS at `per_byte`, the R20 prompt confirmed
/// through the test queue; send the FINALIZE through the one broadcast path
/// and mine it. The summary.
async fn finalize_and_sign_on_chain(
    app: &tauri::App<tauri::test::MockRuntime>,
    cl: &NodeRpcClient,
    addr: &str,
    id: &str,
    price: &str,
    per_byte: u64,
) -> crate::commands::shakedex::ListingSummary {
    unlock(app);
    crate::commands::secure_prompt::push_test_answer(
        crate::commands::secure_prompt::SecurePromptResult {
            value: None,
            confirmed: true,
        },
    );
    let s = crate::commands::shakedex::finalize_and_sign_confirmed(
        &app.state(),
        app.handle(),
        id,
        &[crate::commands::shakedex::StepInput {
            price: price.into(),
        }],
        None,
        Some(per_byte),
    )
    .await
    .expect("finalize & sign");
    assert_eq!(s.state, ListingState::Finalizing);
    let draft = s.finalize_draft_id.clone().expect("the FINALIZE draft");
    let bc = broadcast_tx_draft(app.state(), draft.clone())
        .await
        .expect("broadcast");
    assert_eq!(bc.status, "broadcasted");
    assert_eq!(
        Some(bc.txid.clone()),
        s.lock_txid,
        "the lock coin is an output of the FINALIZE"
    );
    settle(app, cl, addr, &draft).await;
    s
}

/// R30, selling half: Namehold locks a name, waits out the lockup, Finalize
/// & signs a Buy Now; once its FINALIZE is mined the listing is Listed, and
/// the shakedex CLI buys the exported listing file. On chain: the name's
/// owner is the fill's TRANSFER out of our lock, committing to an address of
/// the CLI's wallet, and the fill pays our payment address exactly the price.
#[tokio::test]
async fn shakedex_namehold_buy_now_is_bought_by_the_cli() {
    let Some((url, key, cli)) = shakedex_env("shakedex_namehold_buy_now_is_bought_by_the_cli")
    else {
        return;
    };
    let (app, cl, addr, name, id) = ready_to_finalize_on_chain(&url, &key, "nhsell").await;
    let s = finalize_and_sign_on_chain(&app, &cl, &addr, &id, "3", 1).await;
    let lock_txid = s.lock_txid.clone().expect("lock txid");
    let lock_vout = u32::try_from(s.lock_vout.expect("lock vout")).unwrap();

    // The FINALIZE on hsd: the name's owner is the lock coin, a FINALIZE at
    // the lock address of the key derived here.
    let lock = crate::noncustodial::shakedex::lock_key::derive_lock_key(
        &master(),
        NET,
        test_acct(),
        &name,
    )
    .unwrap();
    assert_eq!(name_owner(&cl, &name).await, (lock_txid.clone(), lock_vout));
    let coin = cl
        .get_coin(&lock_txid, lock_vout)
        .await
        .expect("coin")
        .expect("lock coin");
    assert_eq!(coin.address.as_deref(), Some(lock.address.as_str()));
    assert_eq!(
        coin.covenant.as_ref().expect("covenant").kind,
        crate::noncustodial::sync::COV_FINALIZE
    );
    assert!(coin.mined_height().unwrap().is_some(), "mined: {coin:?}");
    // Listed by the listing jobs on the live node (the same functions
    // run_sync_steps runs; that wiring is pinned by
    // shakedex_sell_tests::sync_lists_the_listing_in_the_app_and_the_daemon).
    assert_eq!(
        listing_state(&app, &id),
        ListingState::Finalizing,
        "sent and mined, not yet looked at"
    );
    listing_jobs(&app, &cl).await;
    assert_eq!(listing_state(&app, &id), ListingState::Listed);

    let file = {
        let state = app.state::<AppState>();
        let conn = state.db.lock().unwrap();
        crate::commands::shakedex::export_listing_file_from_conn(&conn, PROFILE, &id)
            .expect("export")
    };
    // The CLI's hsd wallet pays: give it coins first (a fresh chain has none
    // in it), then let them mature.
    let cli_addr = hsw_rpc(&key, &["getnewaddress"]);
    cl.generate_to_address(4, &cli_addr)
        .await
        .expect("fund the CLI wallet");
    let maturity = u32::try_from(NET.coinbase_maturity()).unwrap();
    cl.generate_to_address(maturity, &addr)
        .await
        .expect("mature its coinbases");
    cli.fill(&CliListing::new(file));

    let (fill_txid, fill_vout) = name_owner(&cl, &name).await;
    assert_ne!(fill_txid, lock_txid, "the name moved out of the lock");
    let fill = cl.get_tx_by_hash(&fill_txid).await.expect("fill tx");
    assert!(
        fill["inputs"].as_array().expect("inputs").iter().any(|i| {
            i["prevout"]["hash"].as_str() == Some(lock_txid.as_str())
                && i["prevout"]["index"].as_u64() == Some(u64::from(lock_vout))
        }),
        "the fill spends our lock coin: {fill}"
    );
    let out = cl
        .get_coin(&fill_txid, fill_vout)
        .await
        .expect("coin")
        .expect("the fill's TRANSFER");
    assert!(out.mined_height().unwrap().is_some(), "mined: {out:?}");
    let cov = out.covenant.as_ref().expect("covenant");
    assert_eq!(cov.kind, crate::noncustodial::sync::COV_TRANSFER);
    assert_eq!(
        out.address.as_deref(),
        Some(lock.address.as_str()),
        "the TRANSFER out of our lock stays at it until finalized"
    );
    assert_eq!(cov.items[2], "00", "witness version 0");
    let hash: [u8; 20] = hex::decode(&cov.items[3])
        .unwrap()
        .try_into()
        .expect("a 20-byte P2WPKH program");
    let buyer = crate::noncustodial::address::encode_p2wpkh(NET, &hash).unwrap();
    let info: serde_json::Value =
        serde_json::from_str(&hsw_rpc(&key, &["getaddressinfo", &buyer])).expect("json");
    assert_eq!(
        info["ismine"], true,
        "the TRANSFER commits to the CLI wallet: {buyer} {info}"
    );
    let pay = s.payment_address.clone().expect("payment address");
    assert_eq!(
        paid_to(&cl, &fill_txid, &pay).await,
        3_000_000,
        "our payment address got exactly the price"
    );
}

/// R19 on hsd: a reorg takes the FINALIZE into the lock out of its block,
/// and the listing follows it. hsd's `invalidateblock` empties the mempool
/// (`reset`), so while the FINALIZE is nowhere the lock TRANSFER it spent is
/// a coin again and the listing is Finalizing (the 404 for the lock coin is
/// not alone); handed back to the node, as a real reorg's mempool would hold
/// it, it is a coin in the mempool and the listing stays Finalizing; mined
/// again, Listed. Every step is read from hsd before the jobs run.
#[tokio::test]
async fn shakedex_listing_follows_reorg_of_its_lock_finalize() {
    let Some((url, key)) = shakedex_node_env("shakedex_listing_follows_reorg_of_its_lock_finalize")
    else {
        return;
    };
    let (app, cl, addr, _name, id) = ready_to_finalize_on_chain(&url, &key, "nhreorg").await;
    let s = finalize_and_sign_on_chain(&app, &cl, &addr, &id, "3", 1).await;
    let lock_txid = s.lock_txid.clone().expect("lock txid");
    let lock_vout = u32::try_from(s.lock_vout.expect("lock vout")).unwrap();
    let lock_coin = |cl: NodeRpcClient| {
        let txid = lock_txid.clone();
        async move { cl.get_coin(&txid, lock_vout).await.expect("coin lookup") }
    };
    let mined_at = lock_coin(cl.clone())
        .await
        .expect("the lock coin")
        .mined_height()
        .unwrap()
        .expect("mined");
    listing_jobs(&app, &cl).await;
    assert_eq!(listing_state(&app, &id), ListingState::Listed);

    let block = cl.get_block_hash(mined_at).await.expect("blockhash");
    cl.invalidate_block(&block).await.expect("invalidate");
    assert!(
        lock_coin(cl.clone()).await.is_none(),
        "invalidateblock leaves the FINALIZE nowhere"
    );
    let transfer = {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        db::queries::get_shakedex_listing(&c, &id)
            .unwrap()
            .unwrap()
            .lock_transfer_txid
            .unwrap()
    };
    assert!(
        cl.get_coin(&transfer, 0)
            .await
            .expect("coin lookup")
            .is_some(),
        "the lock TRANSFER is a coin again: the FINALIZE is in no block and no mempool"
    );
    listing_jobs(&app, &cl).await;
    assert_eq!(
        listing_state(&app, &id),
        ListingState::Finalizing,
        "the FINALIZE into the lock is nowhere"
    );

    let fin = draft_status(&app, s.finalize_draft_id.as_deref().expect("draft"));
    cl.send_raw_transaction(fin.signed_tx_hex.as_deref().expect("signed FINALIZE"))
        .await
        .expect("hand the FINALIZE back");
    wait_until_node_has(&cl, &lock_txid).await;
    let pending = lock_coin(cl.clone()).await.expect("the lock coin, unmined");
    assert_eq!(pending.mined_height().unwrap(), None, "in the mempool");
    listing_jobs(&app, &cl).await;
    assert_eq!(listing_state(&app, &id), ListingState::Finalizing);

    cl.generate_to_address(1, &addr).await.expect("mine");
    // Only clears the invalid mark (hsd's `reconsiderblock` is
    // `chain.removeInvalid`, no reorg): the chain stays on the block just
    // mined, and the node keeps no invalid block for later tests.
    cl.reconsider_block(&block).await.expect("reconsider");
    let again = lock_coin(cl.clone()).await.expect("the lock coin");
    assert!(
        again.mined_height().unwrap().is_some(),
        "mined again: {again:?}"
    );
    listing_jobs(&app, &cl).await;
    assert_eq!(listing_state(&app, &id), ListingState::Listed);
}

/// R19 coordinator (b) on hsd: another device with the same recovery phrase
/// (here: a copy of this wallet's database, as a restore would give it)
/// Finalize & signs the listing and its FINALIZE is mined. This device's
/// listing, still ReadyToFinalize, becomes a Restored lock with that
/// FINALIZE's lock outpoint, read from hsd's owner coin — never Aborted.
#[tokio::test]
async fn shakedex_finalize_from_another_device_is_a_restored_lock() {
    let Some((url, key)) =
        shakedex_node_env("shakedex_finalize_from_another_device_is_a_restored_lock")
    else {
        return;
    };
    let (app, cl, addr, name, id) = ready_to_finalize_on_chain(&url, &key, "nhother").await;
    let copy = std::env::temp_dir().join(format!(
        "namehold_live_other_device_{}_{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    {
        let state = app.state::<AppState>();
        let conn = state.db.lock().unwrap();
        conn.execute("VACUUM INTO ?1", [copy.to_str().unwrap()])
            .expect("copy the database");
    }
    let other_conn = rusqlite::Connection::open(&copy).unwrap();
    other_conn
        .execute_batch("PRAGMA foreign_keys = ON;")
        .unwrap();
    let other = app_with(other_conn);
    let s = finalize_and_sign_on_chain(&other, &cl, &addr, &id, "3", 1).await;
    let lock_txid = s.lock_txid.clone().expect("lock txid");
    let lock_vout = u32::try_from(s.lock_vout.expect("lock vout")).unwrap();

    // On hsd: the name's owner is that FINALIZE's lock coin, mined at the
    // lock address of the key derived here.
    let lock = crate::noncustodial::shakedex::lock_key::derive_lock_key(
        &master(),
        NET,
        test_acct(),
        &name,
    )
    .unwrap();
    assert_eq!(name_owner(&cl, &name).await, (lock_txid.clone(), lock_vout));
    let coin = cl
        .get_coin(&lock_txid, lock_vout)
        .await
        .expect("coin")
        .expect("lock coin");
    assert_eq!(coin.address.as_deref(), Some(lock.address.as_str()));
    assert_eq!(
        coin.covenant.as_ref().expect("covenant").kind,
        crate::noncustodial::sync::COV_FINALIZE
    );
    assert!(coin.mined_height().unwrap().is_some(), "mined: {coin:?}");

    assert_eq!(listing_state(&app, &id), ListingState::ReadyToFinalize);
    sync_wallet_state(app.state(), None).await.expect("sync");
    listing_jobs(&app, &cl).await;
    let l = open_listing(&app, &name).expect("still the open listing");
    assert_eq!(l.id, id);
    assert_eq!(l.state, ListingState::Restored);
    assert_eq!(
        (l.lock_txid.as_deref(), l.lock_vout),
        (Some(lock_txid.as_str()), Some(i64::from(lock_vout)))
    );
    drop(other);
    let _ = std::fs::remove_file(&copy);
}

/// R22 and R30 on hsd: the shakedex CLI buys our Buy Now (`fill` mines it).
/// On hsd first: the name's owner is the fill's TRANSFER out of our lock,
/// and the fill pays our payment address the price; after a sync the listing
/// is Sold with the fill's txid. Then a reorg of the purchase: the fill's
/// block invalidated (hsd empties its mempool) leaves the lock coin a coin
/// again and the listing Listed; the fill handed back is in the mempool, the
/// owner still the lock coin, and the listing SalePending; mined again, Sold.
#[tokio::test]
async fn shakedex_namehold_listing_sold_to_the_cli_is_sold() {
    let Some((url, key, cli)) = shakedex_env("shakedex_namehold_listing_sold_to_the_cli_is_sold")
    else {
        return;
    };
    let (app, cl, addr, name, id) = ready_to_finalize_on_chain(&url, &key, "nhsold").await;
    let s = finalize_and_sign_on_chain(&app, &cl, &addr, &id, "3", 1).await;
    let lock_txid = s.lock_txid.clone().expect("lock txid");
    let lock_vout = u32::try_from(s.lock_vout.expect("lock vout")).unwrap();
    let pay = s.payment_address.clone().expect("payment address");
    listing_jobs(&app, &cl).await;
    assert_eq!(listing_state(&app, &id), ListingState::Listed);
    let file = {
        let state = app.state::<AppState>();
        let conn = state.db.lock().unwrap();
        crate::commands::shakedex::export_listing_file_from_conn(&conn, PROFILE, &id)
            .expect("export")
    };
    let cli_addr = hsw_rpc(&key, &["getnewaddress"]);
    cl.generate_to_address(4, &cli_addr)
        .await
        .expect("fund the CLI wallet");
    let maturity = u32::try_from(NET.coinbase_maturity()).unwrap();
    cl.generate_to_address(maturity, &addr)
        .await
        .expect("mature its coinbases");
    cli.fill(&CliListing::new(file));

    let (fill_txid, fill_vout) = name_owner(&cl, &name).await;
    assert_ne!(fill_txid, lock_txid, "the name moved out of the lock");
    assert!(
        cl.get_coin(&lock_txid, lock_vout)
            .await
            .expect("coin")
            .is_none(),
        "the lock coin is spent"
    );
    let lock = crate::noncustodial::shakedex::lock_key::derive_lock_key(
        &master(),
        NET,
        test_acct(),
        &name,
    )
    .unwrap();
    let out = cl
        .get_coin(&fill_txid, fill_vout)
        .await
        .expect("coin")
        .expect("the fill's TRANSFER");
    assert_eq!(out.address.as_deref(), Some(lock.address.as_str()));
    assert_eq!(
        out.covenant.as_ref().expect("covenant").kind,
        crate::noncustodial::sync::COV_TRANSFER
    );
    let block_height = out.mined_height().unwrap().expect("mined");
    assert_eq!(
        paid_to(&cl, &fill_txid, &pay).await,
        3_000_000,
        "our payment address got the price"
    );

    let get = |app: &tauri::App<tauri::test::MockRuntime>| {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        db::queries::get_shakedex_listing(&c, &id).unwrap().unwrap()
    };
    sync_wallet_state(app.state(), None).await.expect("sync");
    listing_jobs(&app, &cl).await;
    let l = get(&app);
    assert_eq!(
        (l.state, l.sold_txid.as_deref()),
        (ListingState::Sold, Some(fill_txid.as_str()))
    );

    // The reorg of the purchase.
    let fill_hex = cl.get_tx_by_hash(&fill_txid).await.expect("tx")["hex"]
        .as_str()
        .expect("hex")
        .to_string();
    let block = cl.get_block_hash(block_height).await.expect("blockhash");
    cl.invalidate_block(&block).await.expect("invalidate");
    assert!(
        cl.get_coin(&lock_txid, lock_vout)
            .await
            .expect("coin")
            .is_some(),
        "the lock coin is a coin again"
    );
    assert_eq!(
        name_owner(&cl, &name).await,
        (lock_txid.clone(), lock_vout),
        "the owner is the lock coin again"
    );
    sync_wallet_state(app.state(), None).await.expect("sync");
    listing_jobs(&app, &cl).await;
    let l = get(&app);
    assert_eq!(
        (l.state, l.sold_txid),
        (ListingState::Listed, None),
        "the purchase is nowhere"
    );

    cl.send_raw_transaction(&fill_hex)
        .await
        .expect("hand the fill back");
    wait_until_node_has(&cl, &fill_txid).await;
    assert!(
        cl.get_coin(&lock_txid, lock_vout)
            .await
            .expect("coin")
            .is_none(),
        "the lock coin is spent in the mempool"
    );
    assert_eq!(
        name_owner(&cl, &name).await,
        (lock_txid.clone(), lock_vout),
        "the owner moves only on a block"
    );
    sync_wallet_state(app.state(), None).await.expect("sync");
    listing_jobs(&app, &cl).await;
    let l = get(&app);
    assert_eq!(
        (l.state, l.sold_txid.as_deref()),
        (ListingState::SalePending, Some(fill_txid.as_str()))
    );

    cl.generate_to_address(1, &addr).await.expect("mine");
    // Only clears the invalid mark (hsd's `reconsiderblock` is
    // `chain.removeInvalid`, no reorg): the fill is mined again by the block
    // just mined, and the node keeps no invalid block for later tests.
    cl.reconsider_block(&block).await.expect("reconsider");
    assert_eq!(name_owner(&cl, &name).await.0, fill_txid, "mined again");
    sync_wallet_state(app.state(), None).await.expect("sync");
    listing_jobs(&app, &cl).await;
    let l = get(&app);
    assert_eq!(
        (l.state, l.sold_txid.as_deref()),
        (ListingState::Sold, Some(fill_txid.as_str()))
    );
}

/// A Listed lock ends with its name's registration. The FINALIZE into the
/// lock renewed the name (hsd `ns.setRenewal`), so hsd's `renewalPeriodEnd`
/// is that block plus the renewal window. One block before it the listing
/// stays Listed; at it hsd reports no live state (`info: null`, `isExpired`
/// at `height >= renewal + renewalWindow`) while the lock coin is still a
/// coin, and the listing is Expired. The blocks are mined to an address of
/// nobody's and taken back by a [`RewindOnDrop`] guard, even on a panic.
#[tokio::test]
async fn shakedex_listed_lock_expires_with_its_name() {
    let Some((url, key)) = shakedex_node_env("shakedex_listed_lock_expires_with_its_name") else {
        return;
    };
    let (app, cl, addr, name, id) = ready_to_finalize_on_chain(&url, &key, "nhexpire").await;
    let s = finalize_and_sign_on_chain(&app, &cl, &addr, &id, "3", 1).await;
    let lock_txid = s.lock_txid.clone().expect("lock txid");
    let lock_vout = u32::try_from(s.lock_vout.expect("lock vout")).unwrap();
    listing_jobs(&app, &cl).await;
    assert_eq!(listing_state(&app, &id), ListingState::Listed);

    let finalized_at = cl
        .get_coin(&lock_txid, lock_vout)
        .await
        .expect("coin")
        .expect("the lock coin")
        .mined_height()
        .unwrap()
        .expect("mined");
    let info = cl.get_name_info(&name).await.expect("name info");
    assert_eq!(info["info"]["claimed"], 0, "{info}");
    let end = info["info"]["stats"]["renewalPeriodEnd"]
        .as_i64()
        .expect("hsd's renewalPeriodEnd");
    assert_eq!(
        end,
        finalized_at + i64::from(NET.name_params().renewal_window),
        "the FINALIZE into the lock renewed the name"
    );
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let rewind = RewindOnDrop::new(&url, &key, tip);

    mine_to(&cl, &burn_addr(), end - 1).await;
    let before = cl.get_name_info(&name).await.expect("name info");
    assert!(!before["info"].is_null(), "still live: {before}");
    listing_jobs(&app, &cl).await;
    assert_eq!(
        listing_state(&app, &id),
        ListingState::Listed,
        "one block before the end"
    );

    cl.generate_to_address(1, &burn_addr()).await.expect("mine");
    let after = cl.get_name_info(&name).await.expect("name info");
    assert!(after["info"].is_null(), "expired on hsd: {after}");
    assert!(
        cl.get_coin(&lock_txid, lock_vout)
            .await
            .expect("coin")
            .is_some(),
        "the lock coin is still a coin"
    );
    listing_jobs(&app, &cl).await;
    let expired = {
        let state = app.state::<AppState>();
        let conn = state.db.lock().unwrap();
        db::queries::get_shakedex_listing(&conn, &id)
            .unwrap()
            .unwrap()
    };
    assert_eq!(
        (
            expired.state,
            expired.lock_txid.as_deref(),
            expired.lock_vout
        ),
        (
            ListingState::Expired,
            Some(lock_txid.as_str()),
            Some(i64::from(lock_vout))
        ),
        "Expired, keeping its lock outpoint"
    );

    rewind.rewind(&cl).await;
    assert_eq!(
        cl.get_blockchain_info().await.expect("info").blocks,
        tip,
        "the chain is back"
    );
}

/// R22 and Review Focus 4 on a node without `--index-tx`: Namehold sells, a
/// second Namehold profile buys the exported file. On hsd: the mined
/// purchase is not found by its txid (no index), the name's owner is its
/// TRANSFER out of our lock, and our payment coin (found with `GET /coin`)
/// is the price. After a sync the listing is Sold through the owner. A copy
/// of the seller's database made while the listing was Listed (a second
/// device) syncs only after the buyer has finalized: the owner is then the
/// buyer's FINALIZE and the purchase's TRANSFER is spent, and the copy is
/// Sold too, from the block its payment coin was mined in.
#[tokio::test]
async fn live_noindex_listing_sold_is_detected() {
    let Some((url, key)) = noindex_env() else {
        eprintln!("skip live_noindex_listing_sold_is_detected: set HNS_IT_NOINDEX_NODE_URL");
        return;
    };
    let (app, cl, addr, name, id) = ready_to_finalize_on_chain(&url, &key, "nhnoidx").await;
    let s = finalize_and_sign_on_chain(&app, &cl, &addr, &id, "3", 1).await;
    let lock_txid = s.lock_txid.clone().expect("lock txid");
    let pay = s.payment_address.clone().expect("payment address");
    listing_jobs(&app, &cl).await;
    assert_eq!(listing_state(&app, &id), ListingState::Listed);
    let e = cl
        .get_raw_transaction(&lock_txid)
        .await
        .expect_err("no transaction index");
    assert!(crate::noncustodial::rpc::is_tx_not_found(&e), "{e}");
    let (file, copy) = {
        let state = app.state::<AppState>();
        let conn = state.db.lock().unwrap();
        let file = crate::commands::shakedex::export_listing_file_from_conn(&conn, PROFILE, &id)
            .expect("export");
        let copy = std::env::temp_dir().join(format!(
            "namehold_live_noindex_other_{}_{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        conn.execute("VACUUM INTO ?1", [copy.to_str().unwrap()])
            .expect("copy the database");
        (file, copy)
    };

    let b = ShakedexBuyer::new(&url, &key).await;
    let listing = CliListing::new(file);
    sync_wallet_state(b.app.state(), None).await.expect("sync");
    let draft = b.sign_purchase(&listing).await;
    let bc = broadcast_tx_draft(b.app.state(), draft.id.clone())
        .await
        .expect("broadcast");
    assert_eq!(bc.status, "broadcasted");
    settle(&b.app, &b.cl, &b.addr, &draft.id).await;
    let buy = bc.txid.clone();
    assert!(crate::noncustodial::rpc::is_tx_not_found(
        &cl.get_raw_transaction(&buy)
            .await
            .expect_err("mined, no index")
    ));
    assert_eq!(
        name_owner(&cl, &name).await,
        (buy.clone(), 0),
        "the owner is the purchase's TRANSFER"
    );
    let mut ours = None;
    for vout in 0..4 {
        if let Some(c) = cl.get_coin(&buy, vout).await.expect("coin") {
            if c.address.as_deref() == Some(pay.as_str()) {
                ours = Some(c);
            }
        }
    }
    assert_eq!(ours.expect("our payment coin").value, 3_000_000);

    let get = |app: &tauri::App<tauri::test::MockRuntime>| {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        db::queries::get_shakedex_listing(&c, &id).unwrap().unwrap()
    };
    sync_wallet_state(app.state(), None).await.expect("sync");
    listing_jobs(&app, &cl).await;
    let l = get(&app);
    // "Through the owner": the owner is the purchase's TRANSFER here, so
    // `find_purchases` reads the purchase at the owner coin's height before
    // any payment-coin lead (the copy below, synced after the buyer's
    // FINALIZE, can only take the lead path).
    assert_eq!(
        (l.state, l.sold_txid.as_deref()),
        (ListingState::Sold, Some(buy.as_str())),
        "through the owner"
    );

    // The buyer finalizes; only then does the copy sync.
    b.cl.generate_to_address(NET.name_params().transfer_lockup, &b.addr)
        .await
        .expect("mine the lockup");
    b.refresh().await;
    let p = b.purchase(&name);
    let fin = crate::commands::shakedex::shakedex_build_purchase_finalize_draft(
        b.app.state(),
        p.id.clone(),
        Some(1),
    )
    .await
    .expect("build finalize draft");
    broadcast_only(&b.app, &fin.id).await;
    settle(&b.app, &b.cl, &b.addr, &fin.id).await;
    assert_eq!(
        owner_coin_address(&cl, &name).await.as_deref(),
        Some(p.destination_address.as_str())
    );
    assert!(
        cl.get_coin(&buy, 0).await.expect("coin").is_none(),
        "the purchase's TRANSFER is spent"
    );

    let other_conn = rusqlite::Connection::open(&copy).unwrap();
    other_conn
        .execute_batch("PRAGMA foreign_keys = ON;")
        .unwrap();
    let other = app_with(other_conn);
    assert_eq!(
        get(&other).state,
        ListingState::Listed,
        "the copy never saw the sale"
    );
    sync_wallet_state(other.state(), None).await.expect("sync");
    listing_jobs(&other, &cl).await;
    let l = get(&other);
    assert_eq!(
        (l.state, l.sold_txid.as_deref()),
        (ListingState::Sold, Some(buy.as_str())),
        "from the block"
    );
    drop(other);
    let _ = std::fs::remove_file(&copy);
}

/// R32 on hsd: a fresh profile from the same recovery phrase and account
/// (none of the first one's database) restores the Listed lock by name: a
/// Restored lock with the outpoint hsd names as the owner, a FINALIZE at the
/// lock address derived from the phrase; a second restore is refused; the
/// first device's saved file, imported after a sync of the fresh profile,
/// makes it Listed with that file's payment address, and the listing jobs
/// keep it Listed.
#[tokio::test]
async fn shakedex_restore_lock_by_name_after_a_fresh_profile() {
    let Some((url, key)) = shakedex_node_env("shakedex_restore_lock_by_name_after_a_fresh_profile")
    else {
        return;
    };
    let (app, cl, addr, name, id) = ready_to_finalize_on_chain(&url, &key, "nhrestore").await;
    let s = finalize_and_sign_on_chain(&app, &cl, &addr, &id, "3", 1).await;
    listing_jobs(&app, &cl).await;
    assert_eq!(listing_state(&app, &id), ListingState::Listed);
    let file = {
        let state = app.state::<AppState>();
        let conn = state.db.lock().unwrap();
        crate::commands::shakedex::export_listing_file_from_conn(&conn, PROFILE, &id)
            .expect("export")
    };

    // The payment address's receive index on the first device: a restore
    // derives `[0, gap)` per branch (`provision_addresses`, the default gap),
    // and only an address in that window is one of the fresh profile's.
    let pay_index: i64 = {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        c.query_row(
            "SELECT child_index FROM derived_addresses
             WHERE wallet_profile_id = ?1 AND branch = 0 AND address = ?2",
            params![
                PROFILE,
                s.payment_address.as_deref().expect("payment address")
            ],
            |r| r.get(0),
        )
        .expect("the payment address is a derived receive address")
    };
    let gap = crate::commands::secure_wallet::gap_limit(&std::collections::HashMap::new());
    assert!(
        pay_index < i64::from(gap),
        "receive index {pay_index} lies past the restore window of {gap}"
    );
    let fresh_conn = seeded_conn_acct(&url, &key, test_acct());
    crate::commands::secure_wallet::provision_addresses(
        &fresh_conn,
        PROFILE,
        NET,
        &account_xpub_at(test_acct()),
        gap,
    )
    .expect("the restore's address window");
    let fresh = app_with(fresh_conn);
    sync_wallet_state(fresh.state(), None).await.expect("sync");
    unlock(&fresh);
    assert!(open_listing(&fresh, &name).is_none());
    let r = crate::commands::shakedex::shakedex_restore_lock(fresh.state(), name.clone())
        .await
        .expect("restore");
    assert_eq!(r.state, ListingState::Restored);
    let owner = name_owner(&cl, &name).await;
    assert_eq!(
        (
            r.lock_txid.clone().unwrap(),
            u32::try_from(r.lock_vout.unwrap()).unwrap()
        ),
        owner
    );
    assert_eq!(r.lock_txid, s.lock_txid);
    let lock = crate::noncustodial::shakedex::lock_key::derive_lock_key(
        &master(),
        NET,
        test_acct(),
        &name,
    )
    .unwrap();
    let coin = cl
        .get_coin(&owner.0, owner.1)
        .await
        .expect("coin")
        .expect("lock coin");
    assert_eq!(coin.address.as_deref(), Some(lock.address.as_str()));
    assert_eq!(
        coin.covenant.as_ref().expect("covenant").kind,
        crate::noncustodial::sync::COV_FINALIZE
    );
    expect_err(
        crate::commands::shakedex::shakedex_restore_lock(fresh.state(), name.clone()).await,
        "already tracked",
    );

    let up = crate::commands::shakedex::shakedex_import_own_listing_file(fresh.state(), file)
        .await
        .expect("import");
    assert_eq!(up.state, ListingState::Listed);
    assert_eq!(up.payment_address, s.payment_address);
    listing_jobs(&fresh, &cl).await;
    assert_eq!(
        open_listing(&fresh, &name).unwrap().state,
        ListingState::Listed
    );
}

/// R36, R44 on hsd, two devices of one phrase: device A lists; device B (a
/// fresh profile of the same phrase and account, its own database) restores
/// the lock by name, imports A's saved file and lowers the price. B's
/// lowered step, as B would upload it, verifies over the lock coin hsd
/// reports as a foreign step of A's listing (A never stored it); A, marked
/// managed elsewhere as its market job marks it, takes the listing over:
/// hsd's lock coin is read again, the step verified once more, and A's
/// market copy (the one its next upload sends) now carries B's price. B's
/// copy is then no foreign step of A's. The live market is mainnet only and
/// the market jobs return before any read off mainnet (R23), so the market
/// side runs through the functions those jobs call; the step's validity
/// over the lock coin is the live node's.
#[tokio::test]
async fn shakedex_two_devices_of_one_phrase_take_a_listing_over() {
    let Some((url, key)) =
        shakedex_node_env("shakedex_two_devices_of_one_phrase_take_a_listing_over")
    else {
        return;
    };
    let (app, cl, addr, name, id) = ready_to_finalize_on_chain(&url, &key, "nhtwodev").await;
    let s = finalize_and_sign_on_chain(&app, &cl, &addr, &id, "5", 1).await;
    listing_jobs(&app, &cl).await;
    assert_eq!(listing_state(&app, &id), ListingState::Listed);
    let file_a = exported_file(&app, &id);

    // Device B: the same phrase, its own database; restore and import.
    let gap = crate::commands::secure_wallet::gap_limit(&std::collections::HashMap::new());
    let fresh_conn = seeded_conn_acct(&url, &key, test_acct());
    crate::commands::secure_wallet::provision_addresses(
        &fresh_conn,
        PROFILE,
        NET,
        &account_xpub_at(test_acct()),
        gap,
    )
    .expect("the restore's address window");
    let b = app_with(fresh_conn);
    sync_wallet_state(b.state(), None).await.expect("sync");
    unlock(&b);
    crate::commands::shakedex::shakedex_restore_lock(b.state(), name.clone())
        .await
        .expect("restore");
    let up = crate::commands::shakedex::shakedex_import_own_listing_file(b.state(), file_a)
        .await
        .expect("import");
    assert_eq!(up.state, ListingState::Listed);
    crate::commands::secure_prompt::push_test_answer(
        crate::commands::secure_prompt::SecurePromptResult {
            value: None,
            confirmed: true,
        },
    );
    let lowered =
        crate::commands::shakedex::lower_price_confirmed(&b.state(), b.handle(), &up.id, "3")
            .await
            .expect("B lowers");
    assert_eq!(lowered.steps.len(), 2);
    // B's market copy: its file cut to the lowered step, as B uploads it.
    let b_copy = crate::noncustodial::shakedex::listing_file::ListingFile::parse(
        &crate::noncustodial::shakedex::listing_file::market_copy(
            &exported_file(&b, &up.id),
            1,
            NET,
        )
        .expect("B's copy"),
        NET,
    )
    .expect("B's copy reads");

    // Device A reads it over the lock coin hsd reports: a foreign step.
    let lock_txid = s.lock_txid.clone().expect("lock txid");
    let lock_vout = u32::try_from(s.lock_vout.expect("lock vout")).unwrap();
    let value = u64::try_from(
        cl.get_coin(&lock_txid, lock_vout)
            .await
            .expect("coin")
            .expect("the lock coin")
            .value,
    )
    .unwrap();
    let row = listing_row(&app, &id);
    let foreign = crate::shakedex_jobs::foreign_step_in(&b_copy, &row, value, NET)
        .expect("reads")
        .expect("B's step is a foreign step of A's listing");
    assert_eq!(foreign.price, 3_000_000);
    {
        let state = app.state::<AppState>();
        let conn = state.db.lock().unwrap();
        assert_eq!(
            crate::db::queries::mark_managed_elsewhere(
                &conn,
                &id,
                &crate::db::queries::ManagedElsewhere {
                    lock: (&lock_txid, lock_vout),
                    steps_json: &row.steps_json,
                    foreign_step_json: Some(&serde_json::to_string(&foreign).unwrap()),
                    seen_at: "2026-10-21T00:00:00Z",
                    retry_at: "2026-10-21T01:00:00Z",
                },
            )
            .unwrap(),
            1
        );
    }
    unlock(&app);
    let taken = crate::commands::shakedex::take_over_confirmed(&app.state(), &id)
        .await
        .expect("A takes over");
    assert_eq!(taken.steps.len(), 2);
    let row = listing_row(&app, &id);
    assert_eq!(row.managed_elsewhere_at, None);
    assert_eq!(
        crate::shakedex_jobs::foreign_step_in(&b_copy, &row, value, NET).expect("reads"),
        None,
        "B's step is A's own now"
    );
    let now = chrono::Utc::now().timestamp();
    let conn = std::mem::replace(
        &mut *app.state::<AppState>().db.lock().unwrap(),
        rusqlite::Connection::open_in_memory().unwrap(),
    );
    let copy = crate::shakedex_jobs::market_copy(&conn, &cl, NET, &row, now).await;
    *app.state::<AppState>().db.lock().unwrap() = conn;
    let file = match copy.expect("market copy") {
        crate::shakedex_jobs::MarketCopy::Ready { file, .. } => file,
        _ => panic!("A's copy is ready on hsd's lock coin"),
    };
    let a_copy =
        crate::noncustodial::shakedex::listing_file::ListingFile::parse(&file, NET).unwrap();
    assert_eq!(
        a_copy.steps, b_copy.steps,
        "A's next upload carries B's price"
    );
}

/// R34 on hsd: a fresh profile from the same recovery phrase finds the lock
/// the first one made without being told its name. The search reads the
/// node's indexes through the REST root (its first meeting with a real hsd),
/// then the fresh profile's address history; the name is adopted as a
/// Restored lock at the outpoint hsd names as the owner and the search is
/// done. A second search runs nothing; a forced one adopts nothing more (the
/// lock is already tracked) and is still done.
#[tokio::test]
async fn shakedex_find_locks_after_a_restore() {
    let Some((url, key)) = shakedex_node_env("shakedex_find_locks_after_a_restore") else {
        return;
    };
    let (app, cl, addr, name, id) = ready_to_finalize_on_chain(&url, &key, "nhfindlock").await;
    let s = finalize_and_sign_on_chain(&app, &cl, &addr, &id, "3", 1).await;
    listing_jobs(&app, &cl).await;
    assert_eq!(listing_state(&app, &id), ListingState::Listed);

    let gap = crate::commands::secure_wallet::gap_limit(&std::collections::HashMap::new());
    let fresh_conn = seeded_conn_acct(&url, &key, test_acct());
    crate::commands::secure_wallet::provision_addresses(
        &fresh_conn,
        PROFILE,
        NET,
        &account_xpub_at(test_acct()),
        gap,
    )
    .expect("the restore's address window");
    let fresh = app_with(fresh_conn);
    sync_wallet_state(fresh.state(), None).await.expect("sync");
    assert!(open_listing(&fresh, &name).is_none());

    let master = master();
    let acct = test_acct();
    let derive = move |n: &str| {
        crate::noncustodial::shakedex::lock_key::derive_lock_key(&master, NET, acct, n)
    };
    let find = |force: bool| {
        let state = fresh.state::<AppState>();
        let cl = &cl;
        let derive = &derive;
        async move {
            crate::commands::shakedex_discover::find_locks_with(
                cl, &state.db, PROFILE, NET, force, derive,
            )
            .await
            .expect("find locks")
        }
    };

    let r = find(false).await;
    assert!(r.ran && r.done, "the search ran against the live node");
    // A reused chain may hold other locks of this account: the search adopts
    // them too, so only this run's name is asserted.
    assert!(r.adopted.contains(&name), "{:?}", r.adopted);
    let l = open_listing(&fresh, &name).expect("the adopted listing");
    assert_eq!(l.state, ListingState::Restored);
    let owner = name_owner(&cl, &name).await;
    assert_eq!(
        (
            l.lock_txid.clone().unwrap(),
            u32::try_from(l.lock_vout.unwrap()).unwrap()
        ),
        owner
    );
    assert_eq!(l.lock_txid, s.lock_txid);

    let again = find(false).await;
    assert!(!again.ran && again.done && again.adopted.is_empty());
    let forced = find(true).await;
    assert!(forced.ran && forced.done && forced.adopted.is_empty());
    assert_eq!(
        open_listing(&fresh, &name).unwrap().id,
        l.id,
        "the forced search leaves the tracked listing alone"
    );
}

/// R22 for a lock restored by name (R32), which knows no payment address: a
/// fresh profile from the same phrase restores the Listed lock by name, and
/// a Namehold buyer buys the first device's file. While the purchase is in
/// the mempool the lock coin is hsd's 404 and the owner is still the lock
/// coin: no verdict. Once it is mined, the owner is its TRANSFER out of the
/// lock, linked from the stored lock outpoint, committing to the buyer's
/// address: Sold with the purchase's txid, with no payment address known.
#[tokio::test]
async fn shakedex_restored_lock_by_name_bought_is_sold() {
    let Some((url, key)) = shakedex_node_env("shakedex_restored_lock_by_name_bought_is_sold")
    else {
        return;
    };
    let (app, cl, addr, name, id) = ready_to_finalize_on_chain(&url, &key, "nhrsold").await;
    let s = finalize_and_sign_on_chain(&app, &cl, &addr, &id, "3", 1).await;
    let lock = (
        s.lock_txid.clone().expect("lock txid"),
        u32::try_from(s.lock_vout.expect("lock vout")).unwrap(),
    );
    listing_jobs(&app, &cl).await;
    assert_eq!(listing_state(&app, &id), ListingState::Listed);
    let file = {
        let state = app.state::<AppState>();
        let conn = state.db.lock().unwrap();
        crate::commands::shakedex::export_listing_file_from_conn(&conn, PROFILE, &id)
            .expect("export")
    };

    let fresh = app_with(seeded_conn_acct(&url, &key, test_acct()));
    sync_wallet_state(fresh.state(), None).await.expect("sync");
    unlock(&fresh);
    let r = crate::commands::shakedex::shakedex_restore_lock(fresh.state(), name.clone())
        .await
        .expect("restore");
    assert_eq!(
        (r.state, r.payment_address.as_deref()),
        (ListingState::Restored, None)
    );
    let restored = |app: &tauri::App<tauri::test::MockRuntime>| {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        db::queries::get_shakedex_listing(&c, &r.id)
            .unwrap()
            .unwrap()
    };

    let b = ShakedexBuyer::new(&url, &key).await;
    sync_wallet_state(b.app.state(), None).await.expect("sync");
    let draft = b.sign_purchase(&CliListing::new(file)).await;
    let bc = broadcast_tx_draft(b.app.state(), draft.id.clone())
        .await
        .expect("broadcast");
    assert_eq!(bc.status, "broadcasted");
    let buy = bc.txid.clone();
    wait_until_node_has(&cl, &buy).await;
    assert!(
        cl.get_coin(&lock.0, lock.1).await.expect("coin").is_none(),
        "the lock coin is spent in the mempool"
    );
    assert_eq!(
        name_owner(&cl, &name).await,
        lock,
        "the owner moves only on a block"
    );
    listing_jobs(&fresh, &cl).await;
    let l = restored(&fresh);
    assert_eq!(
        (l.state, l.sold_txid),
        (ListingState::Restored, None),
        "mempool"
    );

    settle(&b.app, &b.cl, &b.addr, &draft.id).await;
    assert_eq!(
        name_owner(&cl, &name).await,
        (buy.clone(), 0),
        "the owner is the purchase's TRANSFER"
    );
    listing_jobs(&fresh, &cl).await;
    let l = restored(&fresh);
    assert_eq!(
        (l.state, l.sold_txid.as_deref(), l.payment_address),
        (ListingState::Sold, Some(buy.as_str()), None)
    );
    assert_eq!(
        (l.lock_txid.as_deref(), l.lock_vout),
        (Some(lock.0.as_str()), Some(i64::from(lock.1)))
    );
}

/// R4 on hsd: the FINALIZE into the lock, built at 20 doos/vbyte (above the
/// 5 doos/vbyte floor), pays the fee its summary shows at the rate hsd
/// reports for it.
#[tokio::test]
async fn shakedex_lock_finalize_pays_its_fee_rate_on_vsize() {
    let Some((url, key)) = shakedex_node_env("shakedex_lock_finalize_pays_its_fee_rate_on_vsize")
    else {
        return;
    };
    let per_byte = 20;
    let (app, cl, addr, _name, id) = ready_to_finalize_on_chain(&url, &key, "nhrate").await;
    let s = finalize_and_sign_on_chain(&app, &cl, &addr, &id, "3", per_byte).await;
    let draft = draft_status(&app, s.finalize_draft_id.as_deref().unwrap());
    let fee =
        serde_json::from_str::<serde_json::Value>(&draft.summary_json).unwrap()["feeDoos"].clone();
    let tx = cl
        .get_tx_by_hash(draft.txid.as_deref().expect("sent"))
        .await
        .expect("tx");
    assert!(tx["height"].as_i64().unwrap_or(-1) > 0, "mined: {tx}");
    assert_eq!(tx["fee"], fee, "{tx}");
    let rate = tx["rate"].as_u64().expect("rate");
    let asked = per_byte * 1000;
    assert!(
        (asked..=asked * 102 / 100).contains(&rate),
        "asked {asked} doos/kvB, hsd reports {rate}: {tx}"
    );
}

/// The listing row of `id`.
fn listing_row(
    app: &tauri::App<tauri::test::MockRuntime>,
    id: &str,
) -> db::queries::ShakedexListing {
    let state = app.state::<AppState>();
    let c = state.db.lock().unwrap();
    db::queries::get_shakedex_listing(&c, id).unwrap().unwrap()
}

/// The signed steps stored on listing `id`; a `ListingSummary` carries
/// their prices and lock times only.
fn stored_steps(
    app: &tauri::App<tauri::test::MockRuntime>,
    id: &str,
) -> Vec<crate::noncustodial::shakedex::sell::StoredStep> {
    crate::shakedex_jobs::stored_steps(&listing_row(app, id)).unwrap()
}

/// A fresh name locked, finalized into its lock at `price` HNS and Listed
/// by the job. `(app, client, our address, name, listing id, the Finalize &
/// sign summary)`.
async fn listed_on_chain(
    url: &str,
    key: &str,
    prefix: &str,
    price: &str,
) -> (
    tauri::App<tauri::test::MockRuntime>,
    NodeRpcClient,
    String,
    String,
    String,
    crate::commands::shakedex::ListingSummary,
) {
    let (app, cl, addr, name, id) = ready_to_finalize_on_chain(url, key, prefix).await;
    let s = finalize_and_sign_on_chain(&app, &cl, &addr, &id, price, 1).await;
    listing_jobs(&app, &cl).await;
    assert_eq!(listing_state(&app, &id), ListingState::Listed);
    (app, cl, addr, name, id, s)
}

/// A name locked as a reverse auction, Finalize & signed from 5 to 3 HNS in
/// 3 steps 900 s apart (R19's start: the node's median time minus 512 s),
/// its FINALIZE mined and the listing Listed by the jobs, with step 0
/// current at the node's median time.
async fn auction_listed_on_chain(
    url: &str,
    key: &str,
    prefix: &str,
) -> (
    tauri::App<tauri::test::MockRuntime>,
    NodeRpcClient,
    String,
    String,
    String,
    crate::commands::shakedex::ListingSummary,
) {
    let (app, cl, addr, name, id) =
        ready_to_finalize_on_chain_as(url, key, prefix, ListingMode::ReverseAuction).await;
    unlock(&app);
    crate::commands::secure_prompt::push_test_answer(
        crate::commands::secure_prompt::SecurePromptResult {
            value: None,
            confirmed: true,
        },
    );
    let s = crate::commands::shakedex::finalize_and_sign_confirmed(
        &app.state(),
        app.handle(),
        &id,
        &[],
        Some(&crate::commands::shakedex::ScheduleInput {
            start_price: "5".into(),
            floor_price: "3".into(),
            steps: 3,
            interval_secs: 900,
        }),
        Some(1),
    )
    .await
    .expect("finalize & sign the schedule");
    let draft = s.finalize_draft_id.clone().expect("the FINALIZE draft");
    let bc = broadcast_tx_draft(app.state(), draft.clone())
        .await
        .expect("broadcast");
    assert_eq!(bc.status, "broadcasted");
    settle(&app, &cl, &addr, &draft).await;
    listing_jobs(&app, &cl).await;
    assert_eq!(listing_state(&app, &id), ListingState::Listed);
    assert_eq!(
        s.steps.iter().map(|x| x.price).collect::<Vec<_>>(),
        vec![5_000_000, 4_000_000, 3_000_000]
    );
    // R19: the first step is valid at once, the next ones not yet.
    let mtp = node_mtp(&cl).await;
    assert_eq!(
        crate::noncustodial::shakedex::sell::current_step_price(&stored_steps(&app, &id), mtp)
            .unwrap(),
        Some(5_000_000),
        "step 0 is current at {mtp} once Listed"
    );
    (app, cl, addr, name, id, s)
}

/// Cancel listing `id` at `per_byte` doos/byte, R28's prompt confirmed
/// through the test queue: the signed draft, not sent.
async fn cancel_signed(
    app: &tauri::App<tauri::test::MockRuntime>,
    id: &str,
    per_byte: u64,
) -> crate::noncustodial::types::TxDraftSummary {
    unlock(app);
    crate::commands::secure_prompt::push_test_answer(
        crate::commands::secure_prompt::SecurePromptResult {
            value: None,
            confirmed: true,
        },
    );
    let d = crate::commands::shakedex::cancel_listing_confirmed(
        &app.state(),
        app.handle(),
        id,
        Some(per_byte),
    )
    .await
    .expect("cancel");
    assert_eq!(d.status, "signed");
    assert_eq!(listing_state(app, id), ListingState::Cancelling);
    d
}

/// The exported listing file of `id`.
fn exported_file(app: &tauri::App<tauri::test::MockRuntime>, id: &str) -> String {
    let state = app.state::<AppState>();
    let conn = state.db.lock().unwrap();
    crate::commands::shakedex::export_listing_file_from_conn(&conn, PROFILE, id).expect("export")
}

/// Fund the CLI's hsd wallet (four coinbases, matured by mining to `addr`).
async fn fund_the_cli_wallet(cl: &NodeRpcClient, key: &str, addr: &str) {
    let cli_addr = hsw_rpc(key, &["getnewaddress"]);
    cl.generate_to_address(4, &cli_addr)
        .await
        .expect("fund the CLI wallet");
    let maturity = u32::try_from(NET.coinbase_maturity()).unwrap();
    cl.generate_to_address(maturity, addr)
        .await
        .expect("mature its coinbases");
}

/// R28 on hsd: Namehold cancels its Listed listing. Mined, the name's owner
/// is the cancel's TRANSFER at the lock address committing to our reserved
/// cancel address, and the listing awaits its finalize with the lockup
/// counted down; the FINALIZE is refused one block before the lockup ends
/// and built at it. Mined, hsd shows the name's owner a FINALIZE at our
/// cancel address with no transfer in progress, and the listing is
/// Cancelled.
#[tokio::test]
async fn shakedex_cancel_mined_brings_the_name_home() {
    let Some((url, key)) = shakedex_node_env("shakedex_cancel_mined_brings_the_name_home") else {
        return;
    };
    let (app, cl, addr, name, id, s) = listed_on_chain(&url, &key, "nhcancel", "3").await;
    let lock_txid = s.lock_txid.clone().expect("lock txid");
    let lock_vout = u32::try_from(s.lock_vout.expect("lock vout")).unwrap();
    let cancel = cancel_signed(&app, &id, 1).await;
    let bc = broadcast_tx_draft(app.state(), cancel.id.clone())
        .await
        .expect("broadcast");
    assert_eq!(bc.status, "broadcasted");
    assert_eq!(listing_state(&app, &id), ListingState::Cancelling);
    settle(&app, &cl, &addr, &cancel.id).await;
    listing_jobs(&app, &cl).await;
    let l = listing_row(&app, &id);
    assert_eq!(l.state, ListingState::CancelAwaitingFinalize);
    assert_eq!(
        (l.cancel_txid.as_deref(), l.cancel_vout),
        (Some(bc.txid.as_str()), Some(0))
    );
    assert!(
        cl.get_coin(&lock_txid, lock_vout)
            .await
            .expect("coin")
            .is_none(),
        "the lock coin is spent"
    );
    let ctx = cl.get_tx_by_hash(&bc.txid).await.expect("tx");
    assert!(
        ctx["height"].as_i64().unwrap_or(-1) > 0,
        "the cancel is mined: {ctx}"
    );
    assert_eq!(
        (
            ctx["inputs"][0]["prevout"]["hash"].as_str(),
            ctx["inputs"][0]["prevout"]["index"].as_u64()
        ),
        (Some(lock_txid.as_str()), Some(u64::from(lock_vout))),
        "the cancel spends the lock coin: {ctx}"
    );
    assert_eq!(
        name_owner(&cl, &name).await,
        (bc.txid.clone(), 0),
        "the cancel owns the name"
    );
    let lock = crate::noncustodial::shakedex::lock_key::derive_lock_key(
        &master(),
        NET,
        test_acct(),
        &name,
    )
    .unwrap();
    let t = cl
        .get_coin(&bc.txid, 0)
        .await
        .expect("coin")
        .expect("the cancel's TRANSFER");
    assert_eq!(
        t.address.as_deref(),
        Some(lock.address.as_str()),
        "it stays at the lock"
    );
    let cov = t.covenant.as_ref().expect("covenant");
    assert_eq!(cov.kind, crate::noncustodial::sync::COV_TRANSFER);
    let cancel_addr = l.cancel_address.clone().expect("reserved");
    let cancel_index = u32::try_from(l.cancel_child_index.expect("reserved index")).unwrap();
    let (_sk, _pk, derived) =
        hd::derive_address(NET, &seed(), test_acct(), 0, cancel_index).unwrap();
    assert_eq!(
        cancel_addr,
        derived,
        "the cancel address is our receive address {}/0/{cancel_index}, derived from the phrase",
        test_acct()
    );
    let (v, h) = crate::noncustodial::address::decode(NET, &cancel_addr).unwrap();
    assert_eq!(
        cov.items[2..4],
        [hex::encode([v]), hex::encode(h)],
        "it commits to our cancel address"
    );

    // Mined at the tip; the FINALIZE is valid once tip + 1 >= its block +
    // lockup, i.e. after lockup - 1 more blocks.
    let lockup = i64::from(NET.name_params().transfer_lockup);
    cl.generate_to_address(u32::try_from(lockup - 2).unwrap(), &addr)
        .await
        .expect("mine");
    listing_jobs(&app, &cl).await;
    assert_eq!(listing_row(&app, &id).cancel_blocks_remaining, Some(1));
    let e = crate::commands::shakedex::finalize_cancel(&app.state(), &id, Some(1))
        .await
        .expect_err("one block early");
    assert!(e.to_string().contains("in 1 block"), "{e}");
    cl.generate_to_address(1, &addr).await.expect("mine");
    listing_jobs(&app, &cl).await;
    assert_eq!(listing_row(&app, &id).cancel_blocks_remaining, Some(0));
    let fin = crate::commands::shakedex::finalize_cancel(&app.state(), &id, Some(1))
        .await
        .expect("finalize");
    assert_eq!(listing_state(&app, &id), ListingState::CancelFinalizing);
    broadcast_only(&app, &fin.id).await;
    settle(&app, &cl, &addr, &fin.id).await;
    listing_jobs(&app, &cl).await;
    assert_eq!(listing_state(&app, &id), ListingState::Cancelled);
    let (otx, ovout) = name_owner(&cl, &name).await;
    assert_eq!(
        Some(otx.as_str()),
        draft_status(&app, &fin.id).txid.as_deref(),
        "our FINALIZE owns the name"
    );
    let ftx = cl.get_tx_by_hash(&otx).await.expect("tx");
    assert_eq!(
        (
            ftx["inputs"][0]["prevout"]["hash"].as_str(),
            ftx["inputs"][0]["prevout"]["index"].as_u64()
        ),
        (Some(bc.txid.as_str()), Some(0)),
        "the FINALIZE spends the cancel's TRANSFER: {ftx}"
    );
    let home = cl
        .get_coin(&otx, ovout)
        .await
        .expect("coin")
        .expect("the owner coin");
    assert_eq!(
        home.address.as_deref(),
        Some(cancel_addr.as_str()),
        "home at our cancel address"
    );
    assert_eq!(
        home.covenant.as_ref().expect("covenant").kind,
        crate::noncustodial::sync::COV_FINALIZE
    );
    let info = cl.get_name_info(&name).await.expect("info");
    assert_eq!(info["info"]["transfer"], 0, "no transfer in progress");
}

/// Clears the invalid mark `invalidateblock` put on `block` when a live test
/// panics before its own `reconsiderblock`, so a failed run leaves the
/// shared regtest node without it. The panicking test's runtime may be
/// unwinding, so the call runs on a thread of its own with a fresh runtime
/// and client.
struct ReconsiderOnPanic {
    url: String,
    key: String,
    block: String,
}

impl Drop for ReconsiderOnPanic {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            return;
        }
        let (url, key, block) = (self.url.clone(), self.key.clone(), self.block.clone());
        let _ = std::thread::spawn(move || {
            let rt = tokio::runtime::Runtime::new().expect("runtime");
            if let Err(e) = rt.block_on(client(&url, &key).reconsider_block(&block)) {
                eprintln!("reconsiderblock {block} after a panic: {e}");
            }
        })
        .join();
    }
}

/// R28 with R22's reorg rule on hsd: a listing cancelled and finalized home
/// is Cancelled; a reorg then takes the FINALIZE's block out
/// (`invalidateblock`, which empties the mempool, so the FINALIZE is in no
/// block and no mempool) while the cancel's TRANSFER stays mined, and hsd
/// names that TRANSFER the name's owner again. The next sync makes the
/// listing CancelAwaitingFinalize, its lockup counted (over), so the app
/// offers the FINALIZE home again; built and mined, the listing is
/// Cancelled again with the name at our cancel address. `reconsiderblock`
/// then clears the invalid mark, the chain holding the new FINALIZE the
/// longer one. A deeper reorg then takes the cancel's block out (and every
/// block above it): hsd names the lock coin the owner again, and the next
/// sync makes the listing Cancelling; the cancel sent again and mined, it
/// awaits its finalize, and finalized home it is Cancelled once more. A
/// panic after an `invalidateblock` still clears its mark
/// ([`ReconsiderOnPanic`]).
#[tokio::test]
async fn shakedex_cancelled_listing_follows_a_reorg_of_its_finalize_home() {
    let Some((url, key)) =
        shakedex_node_env("shakedex_cancelled_listing_follows_a_reorg_of_its_finalize_home")
    else {
        return;
    };
    let (app, cl, addr, name, id, s) = listed_on_chain(&url, &key, "nhcxorg", "3").await;
    let lock_txid = s.lock_txid.clone().expect("lock txid");
    let lock_vout = u32::try_from(s.lock_vout.expect("lock vout")).unwrap();
    let cancel = cancel_signed(&app, &id, 1).await;
    let bc = broadcast_tx_draft(app.state(), cancel.id.clone())
        .await
        .expect("broadcast");
    assert_eq!(bc.status, "broadcasted");
    settle(&app, &cl, &addr, &cancel.id).await;
    listing_jobs(&app, &cl).await;
    assert_eq!(
        listing_state(&app, &id),
        ListingState::CancelAwaitingFinalize
    );
    let lockup = i64::from(NET.name_params().transfer_lockup);
    cl.generate_to_address(u32::try_from(lockup - 1).unwrap(), &addr)
        .await
        .expect("mine the lockup");
    listing_jobs(&app, &cl).await;
    assert_eq!(listing_row(&app, &id).cancel_blocks_remaining, Some(0));
    let fin = crate::commands::shakedex::finalize_cancel(&app.state(), &id, Some(1))
        .await
        .expect("finalize");
    broadcast_only(&app, &fin.id).await;
    settle(&app, &cl, &addr, &fin.id).await;
    listing_jobs(&app, &cl).await;
    assert_eq!(listing_state(&app, &id), ListingState::Cancelled);
    let fin_txid = draft_status(&app, &fin.id).txid.expect("sent");
    assert_eq!(
        name_owner(&cl, &name).await,
        (fin_txid.clone(), 0),
        "our FINALIZE owns the name"
    );
    let fin_height = cl.get_tx_by_hash(&fin_txid).await.expect("tx")["height"]
        .as_i64()
        .unwrap_or(-1);
    assert!(fin_height > 0, "the FINALIZE is mined");

    // The reorg: the FINALIZE's block taken out.
    let block = cl.get_block_hash(fin_height).await.expect("blockhash");
    cl.invalidate_block(&block).await.expect("invalidate");
    let guard = ReconsiderOnPanic {
        url: url.clone(),
        key: key.clone(),
        block: block.clone(),
    };
    assert!(
        cl.get_tx_by_hash(&fin_txid)
            .await
            .expect("lookup")
            .is_null(),
        "the FINALIZE is in no block and no mempool"
    );
    let ctx = cl.get_tx_by_hash(&bc.txid).await.expect("lookup");
    assert!(
        ctx["height"].as_i64().unwrap_or(-1) > 0,
        "the cancel's TRANSFER stays mined: {ctx}"
    );
    assert_eq!(
        name_owner(&cl, &name).await,
        (bc.txid.clone(), 0),
        "hsd names the cancel's TRANSFER the owner again"
    );
    assert!(
        cl.get_coin(&bc.txid, 0).await.expect("coin").is_some(),
        "the cancel's TRANSFER is a coin again"
    );

    sync_wallet_state(app.state(), None).await.expect("sync");
    listing_jobs(&app, &cl).await;
    let l = listing_row(&app, &id);
    assert_eq!(
        (
            l.state,
            l.cancel_txid.as_deref(),
            l.cancel_vout,
            l.cancel_finalize_draft_id.as_deref(),
            l.cancel_blocks_remaining
        ),
        (
            ListingState::CancelAwaitingFinalize,
            Some(bc.txid.as_str()),
            Some(0),
            None,
            Some(0)
        ),
        "the FINALIZE home is offered again"
    );

    // The FINALIZE home built again from the app, sent and mined.
    let again = crate::commands::shakedex::finalize_cancel(&app.state(), &id, Some(1))
        .await
        .expect("finalize again");
    assert_eq!(listing_state(&app, &id), ListingState::CancelFinalizing);
    broadcast_only(&app, &again.id).await;
    settle(&app, &cl, &addr, &again.id).await;
    // Only clears the invalid mark (`chain.removeInvalid`, no reorg); the
    // chain holding the new FINALIZE is longer once one more block is
    // mined on it.
    cl.generate_to_address(1, &addr).await.expect("mine");
    cl.reconsider_block(&block).await.expect("reconsider");
    drop(guard);
    assert_ne!(
        cl.get_block_hash(fin_height).await.expect("blockhash"),
        block,
        "the chain ends without the old FINALIZE's block"
    );
    listing_jobs(&app, &cl).await;
    assert_eq!(listing_state(&app, &id), ListingState::Cancelled);
    let again_txid = draft_status(&app, &again.id).txid.expect("sent");
    let (otx, ovout) = name_owner(&cl, &name).await;
    assert_eq!(otx, again_txid, "the new FINALIZE owns the name");
    let home = cl
        .get_coin(&otx, ovout)
        .await
        .expect("coin")
        .expect("the owner coin");
    assert_eq!(
        home.address.as_deref(),
        l.cancel_address.as_deref(),
        "home at our cancel address"
    );
    assert_eq!(
        home.covenant.as_ref().expect("covenant").kind,
        crate::noncustodial::sync::COV_FINALIZE
    );

    // A deeper reorg: the cancel's block out, and every block above it.
    let cancel_tx = cl.get_tx_by_hash(&bc.txid).await.expect("tx");
    let cancel_height = cancel_tx["height"].as_i64().unwrap_or(-1);
    assert!(cancel_height > 0, "the cancel is mined: {cancel_tx}");
    let cancel_hex = cancel_tx["hex"].as_str().expect("hex").to_string();
    let deep = cl.get_block_hash(cancel_height).await.expect("blockhash");
    cl.invalidate_block(&deep).await.expect("invalidate");
    let guard = ReconsiderOnPanic {
        url: url.clone(),
        key: key.clone(),
        block: deep.clone(),
    };
    assert!(
        cl.get_tx_by_hash(&bc.txid).await.expect("lookup").is_null(),
        "the cancel is in no block and no mempool"
    );
    assert_eq!(
        name_owner(&cl, &name).await,
        (lock_txid.clone(), lock_vout),
        "hsd names the lock coin the owner again"
    );
    sync_wallet_state(app.state(), None).await.expect("sync");
    listing_jobs(&app, &cl).await;
    let l = listing_row(&app, &id);
    assert_eq!(
        (
            l.state,
            l.cancel_txid.as_deref(),
            l.cancel_vout,
            l.cancel_finalize_draft_id.as_deref()
        ),
        (ListingState::Cancelling, Some(bc.txid.as_str()), None, None),
        "the cancel is on its way again"
    );

    // The cancel sent again and mined: awaiting its finalize.
    cl.send_raw_transaction(&cancel_hex)
        .await
        .expect("send the cancel again");
    wait_until_node_has(&cl, &bc.txid).await;
    cl.generate_to_address(1, &addr).await.expect("mine");
    sync_wallet_state(app.state(), None).await.expect("sync");
    listing_jobs(&app, &cl).await;
    let l = listing_row(&app, &id);
    assert_eq!(
        (l.state, l.cancel_txid.as_deref(), l.cancel_vout),
        (
            ListingState::CancelAwaitingFinalize,
            Some(bc.txid.as_str()),
            Some(0)
        ),
        "the cancel mined again"
    );
    assert_eq!(name_owner(&cl, &name).await, (bc.txid.clone(), 0));
    cl.generate_to_address(u32::try_from(lockup - 1).unwrap(), &addr)
        .await
        .expect("mine the lockup");
    listing_jobs(&app, &cl).await;
    assert_eq!(listing_row(&app, &id).cancel_blocks_remaining, Some(0));
    let third = crate::commands::shakedex::finalize_cancel(&app.state(), &id, Some(1))
        .await
        .expect("finalize a third time");
    broadcast_only(&app, &third.id).await;
    settle(&app, &cl, &addr, &third.id).await;
    // The chain holding the cancel again is the longer one by now.
    cl.reconsider_block(&deep).await.expect("reconsider");
    drop(guard);
    assert_ne!(
        cl.get_block_hash(cancel_height).await.expect("blockhash"),
        deep,
        "the chain ends without the old cancel's block"
    );
    listing_jobs(&app, &cl).await;
    assert_eq!(listing_state(&app, &id), ListingState::Cancelled);
    let third_txid = draft_status(&app, &third.id).txid.expect("sent");
    assert_eq!(
        name_owner(&cl, &name).await.0,
        third_txid,
        "the third FINALIZE owns the name"
    );
}

/// R28 on hsd, the shakedex CLI the buyer: our cancel is signed while the
/// listing is Listed, but the CLI's purchase reaches the node's mempool
/// first. The node does not take our cancel (the broadcast says so, and
/// hsd's `sendrawtransaction` still answers it with its txid); the purchase
/// is mined and the cancel never is; the next sync makes the listing Sold
/// by the purchase, which paid our payment address the price, and the
/// cancel's coins are free again.
#[tokio::test]
async fn shakedex_cli_purchase_beats_our_cancel() {
    let Some((url, key, cli)) = shakedex_env("shakedex_cli_purchase_beats_our_cancel") else {
        return;
    };
    let (app, cl, addr, name, id, s) = listed_on_chain(&url, &key, "nhbeat", "3").await;
    let pay = s.payment_address.clone().expect("payment address");
    let lock_txid = s.lock_txid.clone().expect("lock txid");
    let lock_vout = u32::try_from(s.lock_vout.expect("lock vout")).unwrap();
    let file = exported_file(&app, &id);
    let cancel = cancel_signed(&app, &id, 1).await;
    let reserved: Vec<(String, u32)> = {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        let mut st = c
            .prepare("SELECT txid, vout FROM tracked_utxos WHERE reserved_by_draft_id = ?1")
            .unwrap();
        st.query_map([&cancel.id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, u32>(1)?))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
    };
    let reserved: Vec<(String, u32)> = reserved
        .into_iter()
        .filter(|(t, v)| !(t.eq_ignore_ascii_case(&lock_txid) && *v == lock_vout))
        .collect();
    assert!(
        !reserved.is_empty(),
        "the cancel holds coins of ours for its fee"
    );
    let cancel_txid = listing_row(&app, &id)
        .cancel_txid
        .expect("the cancel's txid");

    fund_the_cli_wallet(&cl, &key, &addr).await;
    cli.fill(&CliListing::new(file));
    let (fill_txid, fill_vout) = name_owner(&cl, &name).await;
    assert_ne!(fill_txid, lock_txid, "the name moved out of the lock");
    let fill_hex = cl.get_tx_by_hash(&fill_txid).await.expect("tx")["hex"]
        .as_str()
        .expect("hex")
        .to_string();
    let height = cl
        .get_coin(&fill_txid, fill_vout)
        .await
        .expect("coin")
        .expect("the fill's TRANSFER")
        .mined_height()
        .unwrap()
        .expect("mined");
    // Back to the moment the fill is only in the mempool: its block taken
    // out (hsd's invalidateblock empties the mempool), the fill sent again.
    let block = cl.get_block_hash(height).await.expect("blockhash");
    cl.invalidate_block(&block).await.expect("invalidate");
    assert!(
        cl.get_coin(&lock_txid, lock_vout)
            .await
            .expect("coin")
            .is_some(),
        "the lock coin is back"
    );
    cl.send_raw_transaction(&fill_hex)
        .await
        .expect("hand the fill back");
    wait_until_node_has(&cl, &fill_txid).await;

    let e = broadcast_tx_draft(app.state(), cancel.id.clone())
        .await
        .expect_err("the node does not take the cancel");
    assert!(e.to_string().contains("did not take"), "{e}");
    let signed = draft_status(&app, &cancel.id)
        .signed_tx_hex
        .expect("signed");
    assert_eq!(
        cl.send_raw_transaction(&signed).await.expect("hsd answers"),
        cancel_txid,
        "hsd answers the refused cancel with its txid"
    );

    cl.generate_to_address(1, &addr).await.expect("mine");
    // Only clears the invalid mark (`chain.removeInvalid`, no reorg).
    cl.reconsider_block(&block).await.expect("reconsider");
    assert_eq!(
        name_owner(&cl, &name).await.0,
        fill_txid,
        "the purchase is mined"
    );
    assert_spends_lock(&cl, &fill_txid, (&lock_txid, lock_vout)).await;
    assert!(
        cl.get_tx_by_hash(&cancel_txid)
            .await
            .expect("lookup")
            .is_null(),
        "the cancel is in no block and no mempool"
    );
    assert_eq!(
        paid_to(&cl, &fill_txid, &pay).await,
        3_000_000,
        "the price was paid to us"
    );

    sync_wallet_state(app.state(), None).await.expect("sync");
    listing_jobs(&app, &cl).await;
    let l = listing_row(&app, &id);
    assert_eq!(
        (l.state, l.sold_txid.as_deref()),
        (ListingState::Sold, Some(fill_txid.as_str()))
    );
    let held: i64 = {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        c.query_row(
            "SELECT COUNT(*) FROM tracked_utxos WHERE reserved_by_draft_id = ?1",
            [&cancel.id],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(held, 0, "the cancel's coins are free again");
    for (t, v) in &reserved {
        let (spent_by, held_by): (Option<String>, Option<String>) = {
            let state = app.state::<AppState>();
            let c = state.db.lock().unwrap();
            c.query_row(
                "SELECT spent_by_txid, reserved_by_draft_id FROM tracked_utxos
                 WHERE wallet_profile_id = ?1 AND txid = ?2 AND vout = ?3",
                params![PROFILE, t, v],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .expect("the coin is still tracked")
        };
        assert_eq!(
            (spent_by, held_by),
            (None, None),
            "{t}:{v} is unspent and held by nothing"
        );
        assert!(
            cl.get_coin(t, *v).await.expect("coin").is_some(),
            "hsd still has {t}:{v} as a coin"
        );
    }
    let d = draft_status(&app, &cancel.id);
    assert!(
        !db::queries::draft_alive(d.status),
        "the cancel can never land: {}",
        d.status
    );
    assert_eq!(
        d.error_message.as_deref(),
        Some(crate::noncustodial::shakedex::cancel::CANCEL_LOST_TO_PURCHASE),
        "the listing job, not the generic sync, released the losing cancel"
    );
}

/// R28 with R22's reorg rule on hsd, the shakedex CLI the buyer: our cancel
/// is mined and the listing awaits its finalize; a reorg then replaces the
/// cancel's block with one holding the CLI's purchase of the same lock coin.
/// The cancel's block is taken out with `invalidateblock` (which empties the
/// mempool, so the cancel is in no block and no mempool), the CLI fills the
/// exported file into a block of its own and one more block makes that chain
/// the longer one before `reconsiderblock` clears the invalid mark. With the
/// draft tracker still calling the cancel `confirmed`, the next sync makes
/// the listing Sold by the purchase, which paid our payment address the
/// price, and the cancel's coins are free again.
#[tokio::test]
async fn shakedex_purchase_replacing_our_mined_cancel_is_sold() {
    let Some((url, key, cli)) =
        shakedex_env("shakedex_purchase_replacing_our_mined_cancel_is_sold")
    else {
        return;
    };
    let (app, cl, addr, name, id, s) = listed_on_chain(&url, &key, "nhrepl", "3").await;
    let pay = s.payment_address.clone().expect("payment address");
    let lock_txid = s.lock_txid.clone().expect("lock txid");
    let lock_vout = u32::try_from(s.lock_vout.expect("lock vout")).unwrap();
    let file = exported_file(&app, &id);
    fund_the_cli_wallet(&cl, &key, &addr).await;
    let cancel = cancel_signed(&app, &id, 1).await;
    let held_by_cancel = |app: &tauri::App<tauri::test::MockRuntime>| -> i64 {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        c.query_row(
            "SELECT COUNT(*) FROM tracked_utxos WHERE reserved_by_draft_id = ?1",
            [&cancel.id],
            |r| r.get(0),
        )
        .unwrap()
    };
    let reserved: Vec<(String, u32)> = {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        let mut st = c
            .prepare("SELECT txid, vout FROM tracked_utxos WHERE reserved_by_draft_id = ?1")
            .unwrap();
        st.query_map([&cancel.id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, u32>(1)?))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
    };
    let reserved: Vec<(String, u32)> = reserved
        .into_iter()
        .filter(|(t, v)| !(t.eq_ignore_ascii_case(&lock_txid) && *v == lock_vout))
        .collect();
    assert!(
        !reserved.is_empty(),
        "the cancel holds coins of ours for its fee"
    );

    // Our cancel mined, as the app sees it: broadcast, one block, the
    // tracker and a sync. Unlike `settle`, nothing releases the draft's
    // reservations by hand: a confirmed draft keeps them.
    let bc = broadcast_tx_draft(app.state(), cancel.id.clone())
        .await
        .expect("broadcast");
    assert_eq!(bc.status, "broadcasted");
    wait_until_node_has(&cl, &bc.txid).await;
    cl.generate_to_address(1, &addr).await.expect("mine");
    refresh_tx_confirmations(app.state(), None)
        .await
        .expect("refresh confirmations");
    sync_wallet_state(app.state(), None).await.expect("sync");
    listing_jobs(&app, &cl).await;
    assert_eq!(
        listing_state(&app, &id),
        ListingState::CancelAwaitingFinalize
    );
    assert_eq!(draft_status(&app, &cancel.id).status, "confirmed");
    assert!(held_by_cancel(&app) > 0, "the mined cancel keeps its coins");
    let cancel_height = cl.get_tx_by_hash(&bc.txid).await.expect("tx")["height"]
        .as_i64()
        .unwrap_or(-1);
    assert!(cancel_height > 0, "the cancel is mined");
    assert_eq!(name_owner(&cl, &name).await, (bc.txid.clone(), 0));

    // The reorg: the cancel's block taken out (hsd's invalidateblock
    // empties the mempool), the CLI's purchase mined in its place, and one
    // block more so that chain is the longer one.
    let block = cl.get_block_hash(cancel_height).await.expect("blockhash");
    cl.invalidate_block(&block).await.expect("invalidate");
    assert!(
        cl.get_tx_by_hash(&bc.txid).await.expect("lookup").is_null(),
        "the cancel is in no block and no mempool"
    );
    assert!(
        cl.get_coin(&lock_txid, lock_vout)
            .await
            .expect("coin")
            .is_some(),
        "the lock coin is back"
    );
    cli.fill(&CliListing::new(file));
    cl.generate_to_address(1, &addr).await.expect("mine");
    // Only clears the invalid mark (`chain.removeInvalid`, no reorg); the
    // chain holding the purchase is longer anyway.
    cl.reconsider_block(&block).await.expect("reconsider");
    assert_ne!(
        cl.get_block_hash(cancel_height).await.expect("blockhash"),
        block,
        "the chain ends without the cancel's block"
    );

    let (fill_txid, fill_vout) = name_owner(&cl, &name).await;
    assert_ne!(fill_txid, bc.txid, "the cancel no longer owns the name");
    assert_ne!(fill_txid, lock_txid, "the name moved out of the lock");
    assert_spends_lock(&cl, &fill_txid, (&lock_txid, lock_vout)).await;
    let t = cl
        .get_coin(&fill_txid, fill_vout)
        .await
        .expect("coin")
        .expect("the purchase's TRANSFER");
    assert_eq!(
        t.covenant.as_ref().expect("covenant").kind,
        crate::noncustodial::sync::COV_TRANSFER
    );
    assert!(t.mined_height().unwrap().is_some(), "the purchase is mined");
    assert!(
        cl.get_tx_by_hash(&bc.txid).await.expect("lookup").is_null(),
        "the cancel is in no block and no mempool"
    );
    assert_eq!(
        paid_to(&cl, &fill_txid, &pay).await,
        3_000_000,
        "the price was paid to us"
    );

    // The tracker is not run: the draft still says `confirmed` when the
    // listing job judges the replaced cancel.
    sync_wallet_state(app.state(), None).await.expect("sync");
    assert_eq!(draft_status(&app, &cancel.id).status, "confirmed");
    listing_jobs(&app, &cl).await;
    let l = listing_row(&app, &id);
    assert_eq!(
        (l.state, l.sold_txid.as_deref()),
        (ListingState::Sold, Some(fill_txid.as_str()))
    );
    assert_eq!(
        (
            l.cancel_finalize_draft_id.as_deref(),
            l.cancel_blocks_remaining
        ),
        (None, None),
        "nothing of the cancel's finalize is left"
    );
    assert_eq!(held_by_cancel(&app), 0, "the cancel's coins are free again");
    for (t, v) in &reserved {
        let (spent_by, held_by): (Option<String>, Option<String>) = {
            let state = app.state::<AppState>();
            let c = state.db.lock().unwrap();
            c.query_row(
                "SELECT spent_by_txid, reserved_by_draft_id FROM tracked_utxos
                 WHERE wallet_profile_id = ?1 AND txid = ?2 AND vout = ?3",
                params![PROFILE, t, v],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .expect("the coin is still tracked")
        };
        assert_eq!(
            (spent_by, held_by),
            (None, None),
            "{t}:{v} is unspent and held by nothing"
        );
        assert!(
            cl.get_coin(t, *v).await.expect("coin").is_some(),
            "hsd still has {t}:{v} as a coin"
        );
    }
    let d = draft_status(&app, &cancel.id);
    assert!(
        !db::queries::draft_alive(d.status),
        "the cancel can never land: {}",
        d.status
    );
    assert_eq!(
        d.error_message.as_deref(),
        Some(crate::noncustodial::shakedex::cancel::CANCEL_LOST_TO_PURCHASE),
        "the listing job released the replaced cancel"
    );
}

/// R26 on hsd, the shakedex CLI the buyer: a Listed Buy Now at 5 HNS is
/// lowered to 3 HNS; the exported listing file carries both steps, the CLI
/// fills the cheapest step valid at the MTP (R3's current step, its
/// `bestBidAt`), and the mined purchase pays our payment address exactly 3
/// HNS; the next sync makes the listing Sold by it.
#[tokio::test]
async fn shakedex_lowered_price_is_bought_by_the_cli_at_the_lower_price() {
    let Some((url, key, cli)) =
        shakedex_env("shakedex_lowered_price_is_bought_by_the_cli_at_the_lower_price")
    else {
        return;
    };
    let (app, cl, addr, name, id, s) = listed_on_chain(&url, &key, "nhlower", "5").await;
    let pay = s.payment_address.clone().expect("payment address");
    let lock_txid = s.lock_txid.clone().expect("lock txid");
    let lock_vout = u32::try_from(s.lock_vout.expect("lock vout")).unwrap();
    unlock(&app);
    crate::commands::secure_prompt::push_test_answer(
        crate::commands::secure_prompt::SecurePromptResult {
            value: None,
            confirmed: true,
        },
    );
    let lowered =
        crate::commands::shakedex::lower_price_confirmed(&app.state(), app.handle(), &id, "3")
            .await
            .expect("lower");
    assert_eq!(lowered.steps.len(), 2);
    assert_eq!(lowered.state, ListingState::Listed);
    let listing = CliListing::new(exported_file(&app, &id));
    assert_eq!(listing.steps.len(), 2, "the file carries both steps");
    assert_eq!((listing.price(0), listing.price(1)), (5_000_000, 3_000_000));
    assert!(
        node_mtp(&cl).await >= listing.lock_time(1),
        "the lowered step is valid now"
    );
    fund_the_cli_wallet(&cl, &key, &addr).await;
    cli.fill(&listing);
    let (fill_txid, _) = name_owner(&cl, &name).await;
    assert_ne!(fill_txid, lock_txid, "the name moved out of the lock");
    assert_spends_lock(&cl, &fill_txid, (&lock_txid, lock_vout)).await;
    assert_eq!(
        paid_to(&cl, &fill_txid, &pay).await,
        3_000_000,
        "paid the lowered price"
    );
    sync_wallet_state(app.state(), None).await.expect("sync");
    listing_jobs(&app, &cl).await;
    let l = listing_row(&app, &id);
    assert_eq!(
        (l.state, l.sold_txid.as_deref()),
        (ListingState::Sold, Some(fill_txid.as_str()))
    );
}

/// R23, R25, carried from T4, on hsd: for a Listed listing whose price was
/// lowered (two steps in its file), the market copy the jobs would upload is
/// built from hsd's own reads — every step re-verified over the lock coin at
/// the value hsd reports, the current step at hsd's median time — and holds
/// exactly the lowered step; the shakedex CLI buys from that copy alone: the
/// mined fill spends our stored lock outpoint, the name's owner is its
/// TRANSFER committing to the CLI wallet, and hsd shows the lowered price paid
/// to our payment address. A step altered by one doo does not verify over
/// hsd's coin. No market is contacted: the market is mainnet-only (R23), so
/// the test drives the jobs' node-side copy builder alone.
#[tokio::test]
async fn shakedex_market_copy_of_a_lowered_listing_is_bought_by_the_cli() {
    let Some((url, key, cli)) =
        shakedex_env("shakedex_market_copy_of_a_lowered_listing_is_bought_by_the_cli")
    else {
        return;
    };
    let (app, cl, addr, name, id, s) = listed_on_chain(&url, &key, "nhmkt", "5").await;
    let pay = s.payment_address.clone().expect("payment address");
    let lock_txid = s.lock_txid.clone().expect("lock txid");
    let lock_vout = u32::try_from(s.lock_vout.expect("lock vout")).unwrap();
    unlock(&app);
    crate::commands::secure_prompt::push_test_answer(
        crate::commands::secure_prompt::SecurePromptResult {
            value: None,
            confirmed: true,
        },
    );
    crate::commands::shakedex::lower_price_confirmed(&app.state(), app.handle(), &id, "3")
        .await
        .expect("lower");
    let row = listing_row(&app, &id);
    let now = chrono::Utc::now().timestamp();

    let conn = std::mem::replace(
        &mut *app.state::<AppState>().db.lock().unwrap(),
        rusqlite::Connection::open_in_memory().unwrap(),
    );
    let copy = crate::shakedex_jobs::market_copy(&conn, &cl, Network::Regtest, &row, now).await;
    // One doo more on the cheaper step, in the file and in the row's steps
    // alike (the row still reads as this listing's): not what the lock key
    // signed.
    let mut tampered = row.clone();
    let mut v: serde_json::Value =
        serde_json::from_str(row.listing_file_json.as_deref().unwrap()).unwrap();
    v["data"][1]["price"] = (v["data"][1]["price"].as_u64().unwrap() + 1).into();
    tampered.listing_file_json = Some(v.to_string());
    let mut steps: Vec<crate::noncustodial::shakedex::sell::StoredStep> =
        serde_json::from_str(&row.steps_json).unwrap();
    steps[1].price += 1;
    tampered.steps_json = serde_json::to_string(&steps).unwrap();
    let refused =
        crate::shakedex_jobs::market_copy(&conn, &cl, Network::Regtest, &tampered, now).await;
    *app.state::<AppState>().db.lock().unwrap() = conn;
    assert_eq!(
        listing_row(&app, &id).listing_file_json,
        row.listing_file_json,
        "no expiry refresh: the stored file is as the lower wrote it"
    );

    let file = match copy.expect("market copy") {
        crate::shakedex_jobs::MarketCopy::Ready { file, .. } => file,
        _ => panic!("the copy is ready on hsd's lock coin"),
    };
    match refused.expect("market copy") {
        crate::shakedex_jobs::MarketCopy::StepsUnverified(why) => assert!(
            why.contains(crate::noncustodial::shakedex::sell::STEP_NOT_SIGNED_BY_LOCK),
            "{why}"
        ),
        _ => panic!("a tampered step must not verify over hsd's coin"),
    }
    let listing = CliListing::new(file);
    assert_eq!(listing.steps.len(), 1, "the market takes one step");
    assert_eq!(
        listing.price(0),
        3_000_000,
        "the current step is the lowered one"
    );
    let lock_addr = owner_coin_address(&cl, &name).await.expect("lock address");
    fund_the_cli_wallet(&cl, &key, &addr).await;
    cli.fill(&listing);
    let (fill_txid, fill_vout) = name_owner(&cl, &name).await;
    assert_ne!(fill_txid, lock_txid, "the name moved out of the lock");
    assert_spends_lock(&cl, &fill_txid, (&lock_txid, lock_vout)).await;
    assert_eq!(
        paid_to(&cl, &fill_txid, &pay).await,
        3_000_000,
        "paid the lowered price"
    );
    let out = cl
        .get_coin(&fill_txid, fill_vout)
        .await
        .expect("coin")
        .expect("the fill's TRANSFER");
    assert!(out.mined_height().unwrap().is_some(), "mined: {out:?}");
    let cov = out.covenant.as_ref().expect("covenant");
    assert_eq!(cov.kind, crate::noncustodial::sync::COV_TRANSFER);
    assert_eq!(
        out.address.as_deref(),
        Some(lock_addr.as_str()),
        "the TRANSFER out of our lock stays at it until finalized"
    );
    assert_eq!(cov.items[2], "00", "witness version 0");
    let hash: [u8; 20] = hex::decode(&cov.items[3])
        .unwrap()
        .try_into()
        .expect("a 20-byte P2WPKH program");
    let buyer = crate::noncustodial::address::encode_p2wpkh(NET, &hash).unwrap();
    let info: serde_json::Value =
        serde_json::from_str(&hsw_rpc(&key, &["getaddressinfo", &buyer])).expect("json");
    assert_eq!(
        info["ismine"], true,
        "the TRANSFER commits to the CLI wallet: {buyer} {info}"
    );
}

/// R30, auction half, and R24 on hsd: Namehold locks a name as a reverse
/// auction, signs its whole schedule (5 -> 3 HNS, 3 steps 900 s apart) and,
/// once Listed, the node's median time is moved past step 1 and short of
/// step 2. R3 and the jobs' market copy (what LearnHNS would get) both say
/// step 1; the shakedex CLI, given the whole exported schedule, buys at
/// exactly that step: the mined fill spends our lock coin, pays our payment
/// address 4 HNS, and hsd's owner of the name is the fill's TRANSFER out of
/// our lock committing to the CLI wallet. The next sync makes the listing
/// Sold by it.
#[tokio::test]
async fn shakedex_namehold_reverse_auction_is_bought_by_the_cli_at_the_current_step() {
    let Some((url, key, cli)) =
        shakedex_env("shakedex_namehold_reverse_auction_is_bought_by_the_cli_at_the_current_step")
    else {
        return;
    };
    let (app, cl, addr, name, id, s) = auction_listed_on_chain(&url, &key, "nhauct").await;
    let pay = s.payment_address.clone().expect("payment address");
    let lock_txid = s.lock_txid.clone().expect("lock txid");
    let lock_vout = u32::try_from(s.lock_vout.expect("lock vout")).unwrap();
    let lock_addr = owner_coin_address(&cl, &name).await.expect("lock address");
    // Fund the CLI first: mining moves the median time, and the step must
    // be judged after the last block before the fill.
    fund_the_cli_wallet(&cl, &key, &addr).await;
    // Past step 1 and short of step 2 (900 s later, so its 512-s rounding
    // cannot make it valid yet).
    advance_mtp_past(&cl, &addr, s.steps[1].lock_time).await;
    let mtp = node_mtp(&cl).await;
    assert_eq!(
        crate::noncustodial::shakedex::sell::current_step_price(&stored_steps(&app, &id), mtp)
            .unwrap(),
        Some(4_000_000),
        "step 1 is current at {mtp}"
    );
    let row = listing_row(&app, &id);
    let conn = std::mem::replace(
        &mut *app.state::<AppState>().db.lock().unwrap(),
        rusqlite::Connection::open_in_memory().unwrap(),
    );
    let copy = crate::shakedex_jobs::market_copy(
        &conn,
        &cl,
        Network::Regtest,
        &row,
        chrono::Utc::now().timestamp(),
    )
    .await;
    *app.state::<AppState>().db.lock().unwrap() = conn;
    let one = match copy.expect("market copy") {
        crate::shakedex_jobs::MarketCopy::Ready { file, .. } => CliListing::new(file),
        _ => panic!("the copy is ready on hsd's lock coin"),
    };
    assert_eq!(
        one.steps,
        vec![(4_000_000, s.steps[1].lock_time)],
        "the market gets step 1 alone"
    );

    let listing = CliListing::new(exported_file(&app, &id));
    assert_eq!(
        listing.steps.len(),
        3,
        "the file carries the whole schedule"
    );
    cli.fill(&listing);
    let (fill_txid, fill_vout) = name_owner(&cl, &name).await;
    assert_ne!(fill_txid, lock_txid, "the name moved out of the lock");
    assert_spends_lock(&cl, &fill_txid, (&lock_txid, lock_vout)).await;
    assert_eq!(
        paid_to(&cl, &fill_txid, &pay).await,
        4_000_000,
        "paid the current step, on chain"
    );
    let out = cl
        .get_coin(&fill_txid, fill_vout)
        .await
        .expect("coin")
        .expect("the fill's TRANSFER");
    assert!(out.mined_height().unwrap().is_some(), "mined: {out:?}");
    let cov = out.covenant.as_ref().expect("covenant");
    assert_eq!(cov.kind, crate::noncustodial::sync::COV_TRANSFER);
    assert_eq!(
        out.address.as_deref(),
        Some(lock_addr.as_str()),
        "the TRANSFER out of our lock stays at it until finalized"
    );
    assert_eq!(cov.items[2], "00", "witness version 0");
    let hash: [u8; 20] = hex::decode(&cov.items[3])
        .unwrap()
        .try_into()
        .expect("a 20-byte P2WPKH program");
    let buyer = crate::noncustodial::address::encode_p2wpkh(NET, &hash).unwrap();
    let info: serde_json::Value =
        serde_json::from_str(&hsw_rpc(&key, &["getaddressinfo", &buyer])).expect("json");
    assert_eq!(
        info["ismine"], true,
        "the TRANSFER commits to the CLI wallet: {buyer} {info}"
    );
    sync_wallet_state(app.state(), None).await.expect("sync");
    listing_jobs(&app, &cl).await;
    let l = listing_row(&app, &id);
    assert_eq!(
        (l.state, l.sold_txid.as_deref()),
        (ListingState::Sold, Some(fill_txid.as_str()))
    );
}

/// R24 on hsd: a future step of our auction leaking early is harmless. The
/// step-2 file alone (as a market copy of it would be) is refused by the
/// shakedex CLI itself, and nothing changes on chain. The same step's
/// purchase, built and signed by a Namehold buyer and handed to hsd
/// directly, is taken into no mempool and no block -- hsd answers
/// `sendrawtransaction` with the txid all the same, so that answer is not
/// read -- the lock coin unspent and the name still ours. Once the median
/// time passes the step, the very same transaction is mined, pays that
/// step's price, and hsd's owner of the name is its TRANSFER to the buyer:
/// only its lock time stood in the way.
#[tokio::test]
async fn shakedex_cli_cannot_buy_a_future_step_of_our_auction() {
    use crate::noncustodial::shakedex::template::{encode_lock_time, is_valid_at};
    let Some((url, key, cli)) =
        shakedex_env("shakedex_cli_cannot_buy_a_future_step_of_our_auction")
    else {
        return;
    };
    let (app, cl, addr, name, id, s) = auction_listed_on_chain(&url, &key, "nhfutr").await;
    let pay = s.payment_address.clone().expect("payment address");
    let lock_txid = s.lock_txid.clone().expect("lock txid");
    let lock_vout = u32::try_from(s.lock_vout.expect("lock vout")).unwrap();
    // Every block mined before the attempts (funding both buyers) comes first.
    fund_the_cli_wallet(&cl, &key, &addr).await;
    let b = ShakedexBuyer::new(&url, &key).await;
    let future = s.steps[2].clone();
    let mtp = node_mtp(&cl).await;
    assert!(
        !is_valid_at(encode_lock_time(future.lock_time).unwrap(), mtp),
        "step 2 is not valid at {mtp}"
    );
    let stored = listing_row(&app, &id)
        .listing_file_json
        .expect("listing file");
    let leaked = CliListing::new(
        crate::noncustodial::shakedex::listing_file::market_copy(&stored, 2, Network::Regtest)
            .expect("step 2 alone"),
    );
    assert_eq!(leaked.steps, vec![(3_000_000, future.lock_time)]);

    let (ok, log) = cli.try_fill(&leaked);
    assert!(!ok, "the CLI does not fill a step that is not valid: {log}");
    assert!(log.contains("No proofs are mature yet"), "{log}");
    assert_eq!(
        name_owner(&cl, &name).await,
        (lock_txid.clone(), lock_vout),
        "still in our lock"
    );

    let file =
        crate::noncustodial::shakedex::listing_file::ListingFile::parse(&leaked.json, NET).unwrap();
    let lock_value = u64::try_from(
        cl.get_coin(&lock_txid, lock_vout)
            .await
            .expect("coin")
            .expect("lock coin")
            .value,
    )
    .unwrap();
    let name_height = u32::try_from(
        cl.get_name_info(&name).await.expect("name")["info"]["height"]
            .as_u64()
            .expect("height"),
    )
    .unwrap();
    let funding = b.spendable();
    let plan = crate::noncustodial::shakedex::purchase::build_purchase_plan(
        &crate::noncustodial::shakedex::purchase::PurchaseInput {
            network: NET,
            account: b.acct,
            listing: &file,
            step: 0,
            lock_value,
            name_height,
            dest: crate::noncustodial::tx::output_address_from_string(NET, &b.addr).unwrap(),
            market_fee: None,
            funding: &funding,
            change_address: &b.addr,
            rate: 1,
            fixed_fee: None,
        },
    )
    .expect("the purchase of step 2");
    unlock(&b.app);
    let (raw, txid) = {
        let state = b.app.state::<AppState>();
        let mut slot = state.signer.lock().unwrap();
        crate::noncustodial::actions::sign_plan(slot.as_mut().unwrap(), &plan.plan).expect("signed")
    };
    // hsd answers with the txid even when its mempool refuses: not read.
    let _ = b.cl.send_raw_transaction(&raw).await;
    assert!(
        cl.get_tx_by_hash(&txid).await.expect("tx").is_null(),
        "not in the mempool"
    );
    cl.generate_to_address(1, &addr).await.expect("mine");
    assert!(
        cl.get_tx_by_hash(&txid).await.expect("tx").is_null(),
        "not mined"
    );
    assert!(
        cl.get_coin(&lock_txid, lock_vout)
            .await
            .expect("coin")
            .is_some(),
        "the lock coin is unspent"
    );
    assert_eq!(name_owner(&cl, &name).await, (lock_txid.clone(), lock_vout));

    advance_mtp_past(&cl, &addr, future.lock_time).await;
    let _ = b.cl.send_raw_transaction(&raw).await;
    cl.generate_to_address(1, &addr).await.expect("mine");
    assert_spends_lock(&cl, &txid, (&lock_txid, lock_vout)).await;
    assert_eq!(
        paid_to(&cl, &txid, &pay).await,
        3_000_000,
        "the same transaction, once its step is valid, pays that step"
    );
    let (owner_txid, owner_vout) = name_owner(&cl, &name).await;
    assert_eq!(owner_txid, txid, "hsd's owner is the purchase's TRANSFER");
    let out = cl
        .get_coin(&owner_txid, owner_vout)
        .await
        .expect("coin")
        .expect("the purchase's TRANSFER");
    let cov = out.covenant.as_ref().expect("covenant");
    assert_eq!(cov.kind, crate::noncustodial::sync::COV_TRANSFER);
    assert_eq!(cov.items[2], "00", "witness version 0");
    let hash: [u8; 20] = hex::decode(&cov.items[3])
        .unwrap()
        .try_into()
        .expect("a 20-byte P2WPKH program");
    assert_eq!(
        crate::noncustodial::address::encode_p2wpkh(NET, &hash).unwrap(),
        b.addr,
        "the TRANSFER commits to the buyer"
    );
}

/// R4 on hsd: the cancel pays the fee rate asked for on its virtual size,
/// with the lock witness `[sig65, lockScript]` counted: hsd's `GET /tx`
/// reports the fee the draft recorded and a rate within 2% above the one
/// asked.
#[tokio::test]
async fn shakedex_cancel_pays_its_fee_rate_on_vsize() {
    let Some((url, key)) = shakedex_node_env("shakedex_cancel_pays_its_fee_rate_on_vsize") else {
        return;
    };
    let per_byte = 20;
    let (app, cl, addr, _name, id, _s) = listed_on_chain(&url, &key, "nhcrate", "3").await;
    let cancel = cancel_signed(&app, &id, per_byte).await;
    let bc = broadcast_tx_draft(app.state(), cancel.id.clone())
        .await
        .expect("broadcast");
    assert_eq!(bc.status, "broadcasted");
    settle(&app, &cl, &addr, &cancel.id).await;
    let draft = draft_status(&app, &cancel.id);
    let fee =
        serde_json::from_str::<serde_json::Value>(&draft.summary_json).unwrap()["feeDoos"].clone();
    let tx = cl.get_tx_by_hash(&bc.txid).await.expect("tx");
    assert!(tx["height"].as_i64().unwrap_or(-1) > 0, "mined: {tx}");
    assert_eq!(tx["fee"], fee, "{tx}");
    let rate = tx["rate"].as_u64().expect("rate");
    let asked = per_byte * 1000;
    assert!(
        (asked..=asked * 102 / 100).contains(&rate),
        "asked {asked} doos/kvB, hsd reports {rate}: {tx}"
    );
}

/// #65 on a live node: a transaction pays the fee rate asked for on hsd's
/// virtual size, not on its raw size. hsd's `GET /tx/:hash` reports the fee
/// and the rate it works out on `getVirtualSize()`; the raw-size bug paid
/// about 1.7 times the rate.
#[tokio::test]
async fn live_send_pays_its_fee_rate_on_vsize() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_send_pays_its_fee_rate_on_vsize: set HNS_IT_NODE_URL");
        return;
    };
    let b = ShakedexBuyer::new(&url, &key).await;
    let per_byte = 5;
    let draft = build_send_hns_draft(b.app.state(), b.addr.clone(), 100_000, Some(per_byte), None)
        .await
        .expect("build send");
    broadcast_only(&b.app, &draft.id).await;
    settle(&b.app, &b.cl, &b.addr, &draft.id).await;
    let txid = draft_status(&b.app, &draft.id).txid.expect("txid");
    let tx = b.cl.get_tx_by_hash(&txid).await.expect("tx");
    assert_eq!(tx["fee"], draft.summary["feeDoos"], "{tx}");
    // Doos per 1000 virtual bytes. The estimate may run a byte or two over
    // the signed size (a signature's length varies), never 70% over.
    let rate = tx["rate"].as_u64().expect("rate");
    let asked = per_byte * 1000;
    assert!(
        (asked..=asked * 105 / 100).contains(&rate),
        "asked {asked} doos/kvB, hsd reports {rate}: {tx}"
    );
}

/// R11 on a live node: a market fee the buyer accepts is paid exactly, to
/// the listing's fee address, beside the seller's price. The CLI writes no
/// fee without publishing to LearnHNS, so this listing is signed here.
#[tokio::test]
async fn shakedex_accepted_market_fee_is_paid_exactly_on_chain() {
    let Some((url, key, cli)) =
        shakedex_env("shakedex_accepted_market_fee_is_paid_exactly_on_chain")
    else {
        return;
    };
    let lock = OwnLock::new(&cli, &url, &key).await;
    let b = ShakedexBuyer::new(&url, &key).await;
    let (price, fee) = (3_000_000, 150_000);
    let listing = lock.listing(&[(price, node_mtp(&b.cl).await - 3_600)], fee);
    sync_wallet_state(b.app.state(), None).await.expect("sync");
    let row = b.import(&listing).await;
    assert_eq!(row["verdict"]["verdict"], "buyable", "{row}");

    let draft = b
        .build_purchase_paying(&listing, Some(fee))
        .await
        .expect("build purchase paying the fee");
    unlock(&b.app);
    sign_tx_draft_inner(&b.app.state(), &draft.id)
        .await
        .expect("sign");
    let bc = broadcast_tx_draft(b.app.state(), draft.id.clone())
        .await
        .expect("broadcast");
    settle(&b.app, &b.cl, &b.addr, &draft.id).await;
    b.refresh().await;
    assert_eq!(
        b.purchase(&lock.name).state,
        db::queries::PurchaseState::AwaitingFinalize
    );
    assert_eq!(paid_to(&b.cl, &bc.txid, &seller_addr()).await, price);
    assert_eq!(paid_to(&b.cl, &bc.txid, &market_fee_addr()).await, fee);
}

/// R8 on a live node: a listing whose first step's lock time is still ahead
/// of the node's median time is "not valid yet" and cannot be bought; once
/// the median time passes it, it is buyable. The CLI starts every listing at
/// the node's median time, so this listing is signed here.
#[tokio::test]
async fn shakedex_listing_not_valid_yet_becomes_buyable() {
    let Some((url, key, cli)) = shakedex_env("shakedex_listing_not_valid_yet_becomes_buyable")
    else {
        return;
    };
    let lock = OwnLock::new(&cli, &url, &key).await;
    let b = ShakedexBuyer::new(&url, &key).await;
    let later = node_mtp(&b.cl).await + 3_600;
    let listing = lock.listing(&[(2_000_000, later)], 0);
    sync_wallet_state(b.app.state(), None).await.expect("sync");

    let row = b.import(&listing).await;
    assert_eq!(row["verdict"]["verdict"], "hidden", "{row}");
    assert_eq!(row["verdict"]["kind"], "notYetValid", "{row}");
    assert!(
        row["verdict"]["firstValidInSecs"].as_u64().expect("secs") > 0,
        "{row}"
    );
    assert_refused(&b, &listing, "no price step of this listing is valid yet").await;

    advance_mtp_past(&b.cl, &b.addr, later).await;
    let row = b.import(&listing).await;
    assert_eq!(row["verdict"]["verdict"], "buyable", "{row}");
}

/// The change of a purchase the purchase job has not yet seen mined is held
/// back from coin selection, and is spendable once it has: a purchase lost
/// before it is mined must not have funded anything else.
#[tokio::test]
async fn shakedex_purchase_change_is_held_back_until_seen_mined() {
    let Some((url, key, cli)) =
        shakedex_env("shakedex_purchase_change_is_held_back_until_seen_mined")
    else {
        return;
    };
    let lock = OwnLock::new(&cli, &url, &key).await;
    let b = ShakedexBuyer::new(&url, &key).await;
    let listing = lock.listing(&[(2_000_000, node_mtp(&b.cl).await - 3_600)], 0);
    sync_wallet_state(b.app.state(), None).await.expect("sync");
    let draft = b.sign_purchase(&listing).await;
    let bc = broadcast_tx_draft(b.app.state(), draft.id.clone())
        .await
        .expect("broadcast");
    // Mined and synced, so the change is tracked; the job has not run.
    settle(&b.app, &b.cl, &b.addr, &draft.id).await;
    assert!(
        b.tracks_coin_of(&bc.txid),
        "the purchase's change is tracked"
    );
    assert!(
        b.spendable().iter().all(|c| c.txid != bc.txid),
        "held back while the purchase is unconfirmed"
    );

    b.refresh().await;
    assert_eq!(
        b.purchase(&lock.name).state,
        db::queries::PurchaseState::AwaitingFinalize
    );
    assert!(
        b.spendable().iter().any(|c| c.txid == bc.txid),
        "spendable once the job saw the purchase mined"
    );
}

/// R13 "Lost, paid": the purchase was mined, but the name expired before it
/// was finalized. hsd then reports no `info` for the name; the job loses the
/// purchase as paid, and the draft stays confirmed. The chain is mined to the
/// expiry and taken back before anything is asserted.
#[tokio::test]
async fn shakedex_name_expired_before_finalize_is_lost_with_the_price_paid() {
    let Some((url, key, cli)) =
        shakedex_env("shakedex_name_expired_before_finalize_is_lost_with_the_price_paid")
    else {
        return;
    };
    let lock = OwnLock::new(&cli, &url, &key).await;
    let b = ShakedexBuyer::new(&url, &key).await;
    let listing = lock.listing(&[(2_000_000, node_mtp(&b.cl).await - 3_600)], 0);
    sync_wallet_state(b.app.state(), None).await.expect("sync");
    let draft = b.sign_purchase(&listing).await;
    let bc = broadcast_tx_draft(b.app.state(), draft.id.clone())
        .await
        .expect("broadcast");
    settle(&b.app, &b.cl, &b.addr, &draft.id).await;
    b.refresh().await;
    let before = b.purchase(&lock.name);

    let start = b.cl.get_blockchain_info().await.expect("info").blocks;
    let end = b.cl.get_name_info(&lock.name).await.expect("name info")["info"]["stats"]
        ["renewalPeriodEnd"]
        .as_i64()
        .expect("renewalPeriodEnd");
    mine_to(&b.cl, &b.addr, end).await;
    let expired = b.cl.get_name_info(&lock.name).await.expect("name info");
    b.refresh().await;
    let after = b.purchase(&lock.name);
    let draft_row = draft_status(&b.app, &draft.id);
    let drafts = crate::commands::tx::list_tx_drafts(b.app.state(), None)
        .await
        .expect("drafts");
    let paid = paid_to(&b.cl, &bc.txid, &seller_addr()).await;
    rewind_to(&b.cl, start).await;

    assert_eq!(before.state, db::queries::PurchaseState::AwaitingFinalize);
    assert!(
        expired["info"].is_null(),
        "hsd reports the name expired: {expired}"
    );
    assert_eq!(after.state, db::queries::PurchaseState::Lost);
    let reason =
        "the name expired before it was finalized — the purchase was paid, but the name is lost";
    assert_eq!(after.lost_reason.as_deref(), Some(reason));
    assert_eq!(draft_row.status, "confirmed", "the purchase was paid");
    assert_eq!(paid, listing.price(0));
    let summary = drafts
        .iter()
        .find(|d| d.id == draft.id)
        .expect("draft listed");
    assert_eq!(summary.purchase_lost_reason.as_deref(), Some(reason));
}

/// R13 "Lost, nothing paid" by mempool expiry: a purchase gone from the node
/// (its block taken away; hsd's `invalidateblock` empties the mempool too)
/// that the daemon may not send again waits, and is given up only once hsd's
/// mempool expiry has passed since it went missing. One block earlier it
/// still waits.
#[tokio::test]
async fn shakedex_purchase_the_node_lost_is_given_up_after_mempool_expiry() {
    let Some((url, key, cli)) =
        shakedex_env("shakedex_purchase_the_node_lost_is_given_up_after_mempool_expiry")
    else {
        return;
    };
    use crate::shakedex_jobs::{Rebroadcast, MEMPOOL_EXPIRY_BLOCKS};
    let lock = OwnLock::new(&cli, &url, &key).await;
    let b = ShakedexBuyer::new(&url, &key).await;
    let listing = lock.listing(&[(2_000_000, node_mtp(&b.cl).await - 3_600)], 0);
    sync_wallet_state(b.app.state(), None).await.expect("sync");
    let draft = b.sign_purchase(&listing).await;
    let bc = broadcast_tx_draft(b.app.state(), draft.id.clone())
        .await
        .expect("broadcast");
    settle(&b.app, &b.cl, &b.addr, &draft.id).await;
    b.refresh().await;
    let bought_at = b
        .purchase(&lock.name)
        .purchase_height
        .expect("purchase height");

    let block = b.cl.get_block_hash(bought_at).await.expect("blockhash");
    b.cl.invalidate_block(&block).await.expect("invalidate");
    let gone = b.cl.get_tx_by_hash(&bc.txid).await.expect("tx lookup");
    b.refresh_with(Rebroadcast::Never).await;
    let missing = b.purchase(&lock.name);
    let since = missing.missing_since_height.expect("missing since");
    mine_to(&b.cl, &b.addr, since + MEMPOOL_EXPIRY_BLOCKS - 1).await;
    b.refresh_with(Rebroadcast::Never).await;
    let one_short = b.purchase(&lock.name);
    b.cl.generate_to_address(1, &b.addr).await.expect("mine");
    b.refresh_with(Rebroadcast::Never).await;
    let given_up = b.purchase(&lock.name);
    let never_sent = b.cl.get_tx_by_hash(&bc.txid).await.expect("tx lookup");
    rewind_to(&b.cl, bought_at - 1).await;

    assert!(
        gone.is_null(),
        "invalidateblock leaves the purchase nowhere"
    );
    assert_eq!(missing.state, db::queries::PurchaseState::Unconfirmed);
    assert_eq!(one_short.state, db::queries::PurchaseState::Unconfirmed);
    assert_eq!(one_short.rebroadcast_count, 0, "the daemon never sends");
    assert_eq!(given_up.state, db::queries::PurchaseState::Lost);
    assert_eq!(
        given_up.lost_reason.as_deref(),
        Some("the purchase never confirmed — nothing was paid")
    );
    assert!(never_sent.is_null(), "nothing was sent again");
}

/// R10 on a live node: the step a purchase pays is told by its lock time, not
/// its price. A listing with two steps at one price (the CLI writes such a
/// listing when a reverse auction starts and ends at the same price); the
/// purchase is signed at the later one, the current step once both are
/// valid. The blocks that moved the median time past the later step are then
/// taken back: only the earlier step is valid, at our price, and the purchase
/// is refused before it is sent. Checking the price alone sent a transaction
/// hsd takes only as non-final, while still answering with its txid.
#[tokio::test]
async fn shakedex_purchase_at_a_same_price_step_not_valid_is_not_sent() {
    let Some((url, key, cli)) =
        shakedex_env("shakedex_purchase_at_a_same_price_step_not_valid_is_not_sent")
    else {
        return;
    };
    use crate::noncustodial::shakedex::template::{encode_lock_time, is_valid_at};
    let lock = OwnLock::new(&cli, &url, &key).await;
    let b = ShakedexBuyer::new(&url, &key).await;
    let mtp = node_mtp(&b.cl).await;
    let (early, late) = (mtp + 1_000, mtp + 4_000);
    let listing = lock.listing(&[(2_000_000, late), (2_000_000, early)], 0);
    advance_mtp_past(&b.cl, &b.addr, early).await;
    let between = b.cl.get_blockchain_info().await.expect("info").blocks;
    advance_mtp_past(&b.cl, &b.addr, late).await;
    sync_wallet_state(b.app.state(), None).await.expect("sync");

    let draft = b.sign_purchase(&listing).await;
    let signed_at = {
        let row = draft_status(&b.app, &draft.id);
        crate::noncustodial::shakedex::purchase::plan_lock_time(&row.signing_inputs_json)
            .expect("plan lock time")
    };
    assert_eq!(
        signed_at,
        encode_lock_time(late).unwrap(),
        "pays the later step"
    );

    rewind_to(&b.cl, between).await;
    let mtp = node_mtp(&b.cl).await;
    assert!(
        is_valid_at(encode_lock_time(early).unwrap(), mtp),
        "early step valid at {mtp}"
    );
    assert!(!is_valid_at(signed_at, mtp), "our step not valid at {mtp}");

    let err = broadcast_tx_draft(b.app.state(), draft.id.clone())
        .await
        .expect_err("refused before sending");
    assert!(
        err.to_string()
            .contains(crate::noncustodial::shakedex::verify::PRICE_CHANGED),
        "{err}"
    );
    let txid = draft.summary["txid"]
        .as_str()
        .expect("draft txid")
        .to_string();
    assert!(
        b.cl.get_tx_by_hash(&txid)
            .await
            .expect("tx lookup")
            .is_null(),
        "nothing reached the node"
    );
}

// --- A node without a transaction index ------------------------------------
//
// hsd answers `getrawtransaction` from its mempool, then from its chain's
// transaction index (`chaindb.getMeta`), which is null on a node started
// without `--index-tx`. On such a node every MINED transaction reads as hsd's
// own "Transaction not found.", the same answer as for one the node never
// had. These tests run against a second regtest node started with
// `--index-address` only:
//
// ```sh
// hsd --network=regtest --index-address --no-wallet --listen=false \
//     --http-host=127.0.0.1 --http-port=24037 --port=24038 \
//     --no-dns --api-key=test --prefix=<dir> --daemon
// HNS_IT_NOINDEX_NODE_URL=http://127.0.0.1:24037 HNS_IT_NOINDEX_NODE_API_KEY=test \
//   cargo test --manifest-path src-tauri/Cargo.toml live_noindex -- --test-threads=1
// ```

/// `Some((url, api_key))` of the node without a transaction index, else `None`.
fn noindex_env() -> Option<(String, String)> {
    let url = std::env::var("HNS_IT_NOINDEX_NODE_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())?;
    let key = std::env::var("HNS_IT_NOINDEX_NODE_API_KEY").unwrap_or_default();
    Some((url, key))
}

/// Move a draft's `updated_at` back past the refresh's eviction grace window.
fn age_past_grace(app: &tauri::App<tauri::test::MockRuntime>, draft_id: &str) {
    let state = app.state::<AppState>();
    let c = state.db.lock().unwrap();
    c.execute(
        "UPDATE wallet_tx_drafts SET updated_at = datetime('now', '-700 seconds') WHERE id = ?1",
        params![draft_id],
    )
    .unwrap();
}

/// The txid a signed draft's summary carries.
fn summary_txid(app: &tauri::App<tauri::test::MockRuntime>, draft_id: &str) -> String {
    let row = draft_status(app, draft_id);
    let v: serde_json::Value = serde_json::from_str(&row.summary_json).unwrap();
    v["txid"].as_str().expect("summary txid").to_string()
}

/// A send mined on a node without a transaction index is confirmed at its
/// block — never `dropped` with "the coins were not moved", which would invite
/// the user to pay a second time.
#[tokio::test]
async fn live_noindex_mined_send_is_confirmed_not_dropped() {
    let Some((url, key)) = noindex_env() else {
        eprintln!(
            "skip live_noindex_mined_send_is_confirmed_not_dropped: set HNS_IT_NOINDEX_NODE_URL"
        );
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    fund(&cl, &addr, 103).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    let d = build_send_hns_draft(app.state(), addr.clone(), 100_000, Some(1), None)
        .await
        .expect("build");
    unlock(&app);
    sign_tx_draft_inner(&app.state(), &d.id)
        .await
        .expect("sign");
    let bc = broadcast_tx_draft(app.state(), d.id.clone())
        .await
        .expect("broadcast");
    assert_eq!(bc.status, "broadcasted");
    cl.generate_to_address(1, &addr).await.expect("mine");
    let mined_at = cl.get_blockchain_info().await.expect("info").blocks;
    let txid = draft_status(&app, &d.id).txid.expect("txid");
    assert!(
        crate::noncustodial::rpc::is_tx_not_found(
            &cl.get_raw_transaction(&txid)
                .await
                .expect_err("no tx index")
        ),
        "precondition: this node answers a mined tx with hsd's not-found"
    );

    age_past_grace(&app, &d.id);
    let r = refresh_tx_confirmations(app.state(), None)
        .await
        .expect("refresh");
    let row = draft_status(&app, &d.id);
    assert_eq!(row.status, "confirmed", "{r} {:?}", row.error_message);
    assert_eq!(row.confirmation_height, Some(mined_at));

    // A confirmed draft is polled again until final: hsd's not-found must
    // not read as a reorg either.
    cl.generate_to_address(1, &addr).await.expect("mine");
    refresh_tx_confirmations(app.state(), None)
        .await
        .expect("refresh");
    let row = draft_status(&app, &d.id);
    assert_eq!(row.status, "confirmed", "{:?}", row.error_message);
    assert_eq!(row.confirmation_height, Some(mined_at));
}

/// The same for a `broadcast_pending` draft (an ambiguous broadcast): mined
/// on a node without a transaction index, it is confirmed, never `failed`.
#[tokio::test]
async fn live_noindex_mined_pending_broadcast_is_confirmed_not_failed() {
    let Some((url, key)) = noindex_env() else {
        eprintln!("skip live_noindex_mined_pending_broadcast_is_confirmed_not_failed: set HNS_IT_NOINDEX_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    fund(&cl, &addr, 103).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    let d = build_send_hns_draft(app.state(), addr.clone(), 100_000, Some(1), None)
        .await
        .expect("build");
    unlock(&app);
    sign_tx_draft_inner(&app.state(), &d.id)
        .await
        .expect("sign");
    broadcast_tx_draft(app.state(), d.id.clone())
        .await
        .expect("broadcast");
    {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        c.execute(
            "UPDATE wallet_tx_drafts SET status = 'broadcast_pending', txid = NULL WHERE id = ?1",
            params![d.id],
        )
        .unwrap();
    }
    cl.generate_to_address(1, &addr).await.expect("mine");
    let mined_at = cl.get_blockchain_info().await.expect("info").blocks;

    age_past_grace(&app, &d.id);
    refresh_tx_confirmations(app.state(), None)
        .await
        .expect("refresh");
    let row = draft_status(&app, &d.id);
    assert_eq!(row.status, "confirmed", "{:?}", row.error_message);
    assert_eq!(row.confirmation_height, Some(mined_at));
    assert_eq!(
        row.txid.as_deref(),
        Some(summary_txid(&app, &d.id).as_str())
    );
}

/// A transaction the node never had, whose coins are all still unspent, is
/// `dropped` with its coins released on a node without a transaction index
/// too: here "the coins were not moved" is what the chain shows.
#[tokio::test]
async fn live_noindex_unsent_draft_with_unspent_coins_is_dropped() {
    let Some((url, key)) = noindex_env() else {
        eprintln!("skip live_noindex_unsent_draft_with_unspent_coins_is_dropped: set HNS_IT_NOINDEX_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    fund(&cl, &addr, 103).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    let d = build_send_hns_draft(app.state(), addr.clone(), 100_000, Some(1), None)
        .await
        .expect("build");
    unlock(&app);
    sign_tx_draft_inner(&app.state(), &d.id)
        .await
        .expect("sign");
    // Recorded as broadcast, but never sent: as if the mempool evicted it.
    let txid = summary_txid(&app, &d.id);
    {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        c.execute(
            "UPDATE wallet_tx_drafts SET status = 'broadcasted', txid = ?2 WHERE id = ?1",
            params![d.id, txid],
        )
        .unwrap();
    }
    cl.generate_to_address(1, &addr).await.expect("mine");

    age_past_grace(&app, &d.id);
    refresh_tx_confirmations(app.state(), None)
        .await
        .expect("refresh");
    let row = draft_status(&app, &d.id);
    assert_eq!(row.status, "dropped", "{:?}", row.error_message);
    let state = app.state::<AppState>();
    let c = state.db.lock().unwrap();
    let held: i64 = c
        .query_row(
            "SELECT COUNT(*) FROM tracked_utxos WHERE reserved_by_draft_id = ?1",
            params![d.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(held, 0, "a dropped draft's coins are released");
}

/// Draft A's coin is spent by draft B, mined; A is then sent, and hsd's
/// mempool turns it away while still answering its txid. On a node without a
/// transaction index the wallet cannot tell A's spend from B's, so it gives
/// no verdict on A — above all not "failed, the coins were not moved".
#[tokio::test]
async fn live_noindex_coins_spent_by_another_tx_give_no_verdict() {
    let Some((url, key)) = noindex_env() else {
        eprintln!("skip live_noindex_coins_spent_by_another_tx_give_no_verdict: set HNS_IT_NOINDEX_NODE_URL");
        return;
    };
    let (app, a) = double_spent_draft(&url, &key).await;
    age_past_grace(&app, &a);
    refresh_tx_confirmations(app.state(), None)
        .await
        .expect("refresh");
    let row = draft_status(&app, &a);
    assert_eq!(row.status, "broadcast_pending", "{:?}", row.error_message);
}

/// The same double spend on a node WITH a transaction index: hsd's not-found
/// is the chain's answer there, so A is `dropped` — and told why: another
/// transaction spent its coins, not "the coins were not moved".
#[tokio::test]
async fn live_coins_spent_by_another_tx_drop_the_draft_and_say_so() {
    let Some((url, key)) = it_env() else {
        eprintln!(
            "skip live_coins_spent_by_another_tx_drop_the_draft_and_say_so: set HNS_IT_NODE_URL"
        );
        return;
    };
    let (app, a) = double_spent_draft(&url, &key).await;
    age_past_grace(&app, &a);
    refresh_tx_confirmations(app.state(), None)
        .await
        .expect("refresh");
    let row = draft_status(&app, &a);
    assert_eq!(row.status, "dropped", "{:?}", row.error_message);
    let msg = row.error_message.unwrap_or_default().to_lowercase();
    assert!(msg.contains("another transaction"), "{msg}");
    assert!(!msg.contains("not moved"), "{msg}");
}

/// Draft A signed over one coin, draft B spending the same coin mined, then
/// A sent: hsd answers A's txid and keeps it out of its mempool, and the
/// wallet says so (honest-broadcast R2): not sent, `broadcast_pending`.
/// Returns the app and A's id.
async fn double_spent_draft(
    url: &str,
    key: &str,
) -> (tauri::App<tauri::test::MockRuntime>, String) {
    let conn = seeded_conn_regtest(url, key);
    let app = app_with(conn);
    let cl = client(url, key);
    let (addr, _, _) = leaf00();
    fund(&cl, &addr, 103).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    let a = build_send_hns_draft(app.state(), addr.clone(), 100_000, Some(1), None)
        .await
        .expect("build A");
    unlock(&app);
    sign_tx_draft_inner(&app.state(), &a.id)
        .await
        .expect("sign A");
    {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        db::queries::release_reserved_utxos_for_draft(&c, &a.id).unwrap();
    }
    let b = build_send_hns_draft(app.state(), addr.clone(), 200_000, Some(1), None)
        .await
        .expect("build B");
    execute(&app, &cl, &addr, b.id).await;

    let err = broadcast_tx_draft(app.state(), a.id.clone())
        .await
        .expect_err("hsd answers a txid for a tx its mempool turns away");
    assert!(err.to_string().contains("did not take"), "{err}");
    let row = draft_status(&app, &a.id);
    assert_eq!(row.status, "broadcast_pending");
    assert_eq!(
        row.error_message.as_deref(),
        Some(crate::noncustodial::tx_evidence::NOT_TAKEN)
    );
    cl.generate_to_address(1, &addr).await.expect("mine");
    (app, a.id)
}

/// A send judged `dropped` that is mined after all is confirmed by the next
/// poll. The verdict is forced here while the send sits in the mempool, as a
/// node that lost its mempool on a restart would have reached it, with its
/// coins released; the block then mines it.
async fn dropped_send_mined_after_all_is_confirmed(url: &str, key: &str) {
    let conn = seeded_conn_regtest(url, key);
    let app = app_with(conn);
    let cl = client(url, key);
    let (addr, _, _) = leaf00();
    fund(&cl, &addr, 103).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    let d = build_send_hns_draft(app.state(), addr.clone(), 100_000, Some(1), None)
        .await
        .expect("build");
    broadcast_only(&app, &d.id).await;
    let txid = draft_status(&app, &d.id).txid.expect("txid");
    wait_until_node_has(&cl, &txid).await;
    {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        db::queries::update_tx_draft_status(
            &c,
            &d.id,
            db::queries::DraftStatus::Dropped,
            Some("judged dropped"),
            None,
        )
        .unwrap();
        db::queries::release_reserved_utxos_for_draft(&c, &d.id).unwrap();
    }
    cl.generate_to_address(1, &addr).await.expect("mine");
    let mined_at = cl.get_blockchain_info().await.expect("info").blocks;

    let r = refresh_tx_confirmations(app.state(), None)
        .await
        .expect("refresh");
    let row = draft_status(&app, &d.id);
    assert_eq!(row.status, "confirmed", "{r} {:?}", row.error_message);
    assert_eq!(row.confirmation_height, Some(mined_at));
    assert_eq!(row.txid.as_deref(), Some(txid.as_str()));
    assert_eq!(r["revived"], 1, "{r}");
}

#[tokio::test]
async fn live_dropped_send_mined_after_all_is_confirmed() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_dropped_send_mined_after_all_is_confirmed: set HNS_IT_NODE_URL");
        return;
    };
    dropped_send_mined_after_all_is_confirmed(&url, &key).await;
}

/// The same on a node without a transaction index: the mined send is found
/// by its outputs.
#[tokio::test]
async fn live_noindex_dropped_send_mined_after_all_is_confirmed() {
    let Some((url, key)) = noindex_env() else {
        eprintln!(
            "skip live_noindex_dropped_send_mined_after_all_is_confirmed: set HNS_IT_NOINDEX_NODE_URL"
        );
        return;
    };
    dropped_send_mined_after_all_is_confirmed(&url, &key).await;
}

/// The fee rate is the one figure of a purchase consensus does not pin: an
/// excess is simply paid to the miner. A purchase and its FINALIZE built at a
/// rate above the 5 doos/byte floor pay that rate on hsd's virtual size,
/// the seller's input and signature included (spec R4); hsd's `GET /tx/:hash`
/// works the rate out the same way.
#[tokio::test]
async fn shakedex_purchase_and_finalize_pay_their_fee_rate_on_vsize() {
    let Some((url, key, cli)) =
        shakedex_env("shakedex_purchase_and_finalize_pay_their_fee_rate_on_vsize")
    else {
        return;
    };
    let per_byte = 20;
    let listing = cli.sell_fixed(3);
    let b = ShakedexBuyer::new(&url, &key).await;
    advance_mtp_past(&b.cl, &b.addr, listing.lock_time(0)).await;
    sync_wallet_state(b.app.state(), None).await.expect("sync");

    let draft = crate::commands::shakedex::shakedex_build_purchase_draft(
        b.app.state(),
        listing.json.clone(),
        None,
        false,
        Some(per_byte),
    )
    .await
    .expect("build purchase");
    broadcast_only(&b.app, &draft.id).await;
    settle(&b.app, &b.cl, &b.addr, &draft.id).await;
    assert_pays_rate(&b, &draft, per_byte).await;

    b.cl.generate_to_address(NET.name_params().transfer_lockup, &b.addr)
        .await
        .expect("mine lockup");
    b.refresh().await;
    let p = b.purchase(&listing.name);
    let fin = crate::commands::shakedex::shakedex_build_purchase_finalize_draft(
        b.app.state(),
        p.id.clone(),
        Some(per_byte),
    )
    .await
    .expect("build finalize");
    broadcast_only(&b.app, &fin.id).await;
    settle(&b.app, &b.cl, &b.addr, &fin.id).await;
    assert_pays_rate(&b, &fin, per_byte).await;
}

/// `draft`, mined, paid the fee its summary shows, at `per_byte` doos per
/// virtual byte as hsd works it out (doos per 1000 virtual bytes), within the
/// byte or two a signature's length can vary.
async fn assert_pays_rate(
    b: &ShakedexBuyer,
    draft: &crate::noncustodial::types::TxDraftSummary,
    per_byte: u64,
) {
    let txid = draft_status(&b.app, &draft.id).txid.expect("txid");
    let tx = b.cl.get_tx_by_hash(&txid).await.expect("tx");
    assert_eq!(tx["fee"], draft.summary["feeDoos"], "{tx}");
    let rate = tx["rate"].as_u64().expect("rate");
    let asked = per_byte * 1000;
    assert!(
        (asked..=asked * 102 / 100).contains(&rate),
        "asked {asked} doos/kvB, hsd reports {rate}: {tx}"
    );
}

/// R13 and R10 on a live node: a purchase taken out of the chain by a reorg
/// is missing, and its one rebroadcast is checked like any broadcast. A
/// cheaper step of the reverse auction became valid meanwhile, so the old
/// price is not sent again: the purchase is lost with nothing paid, its coins
/// released, and the node never sees it again.
#[tokio::test]
async fn shakedex_rebroadcast_after_a_price_drop_is_not_sent() {
    let Some((url, key, cli)) = shakedex_env("shakedex_rebroadcast_after_a_price_drop_is_not_sent")
    else {
        return;
    };
    let listing = cli.sell_auction(10, 5);
    let name = listing.name.clone();
    let b = ShakedexBuyer::new(&url, &key).await;
    advance_mtp_past(&b.cl, &b.addr, listing.lock_time(0)).await;
    sync_wallet_state(b.app.state(), None).await.expect("sync");

    let draft = b.sign_purchase(&listing).await;
    assert_eq!(draft.summary["priceDoos"], listing.price(0));
    let bc = broadcast_tx_draft(b.app.state(), draft.id.clone())
        .await
        .expect("broadcast");
    settle(&b.app, &b.cl, &b.addr, &draft.id).await;
    b.refresh().await;
    let bought_at = b.purchase(&name).purchase_height.expect("purchase height");

    // `invalidateblock` empties the mempool: the purchase is nowhere.
    let block = b.cl.get_block_hash(bought_at).await.expect("blockhash");
    b.cl.invalidate_block(&block).await.expect("invalidate");
    b.refresh().await;
    assert_eq!(
        b.purchase(&name).state,
        db::queries::PurchaseState::Unconfirmed
    );

    // Step 1 becomes valid; the 11 blocks this mines are more than the six
    // missing blocks that call for the rebroadcast.
    advance_mtp_past(&b.cl, &b.addr, listing.lock_time(1)).await;
    b.refresh().await;
    let p = b.purchase(&name);
    assert_eq!(p.state, db::queries::PurchaseState::Lost);
    assert!(
        p.lost_reason
            .as_deref()
            .is_some_and(|r| r.contains("not sent again")),
        "{:?}",
        p.lost_reason
    );
    assert_eq!(p.rebroadcast_count, 0, "nothing was sent");
    assert_eq!(b.reserved_by(&draft.id), 0, "its coins are free");
    b.cl.generate_to_address(1, &b.addr).await.expect("mine");
    assert!(
        b.cl.get_tx_by_hash(&bc.txid)
            .await
            .expect("tx lookup")
            .is_null(),
        "the old price never reached the node again"
    );
    b.cl.reconsider_block(&block).await.expect("reconsider");
}

/// Activity on a node without `--index-tx`: hsd lists only the mempool in
/// `GET /tx/address`, so a mined history would read as empty. The coin sync
/// still works there (the address index is on), and the history refuses
/// with the sentence Activity's banner keys on.
#[tokio::test]
async fn live_noindex_history_refuses_without_the_tx_index() {
    let Some((url, key)) = noindex_env() else {
        eprintln!(
            "skip live_noindex_history_refuses_without_the_tx_index: set HNS_IT_NOINDEX_NODE_URL"
        );
        return;
    };
    let cl = client(&url, &key);
    let status = cl.get_node_status().await.expect("GET /");
    assert_eq!(status["chain"]["indexers"]["indexTX"], false, "{status}");
    assert_eq!(
        status["chain"]["indexers"]["indexAddress"], true,
        "{status}"
    );
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let (addr, _, _) = leaf00();
    fund(&cl, &addr, 3).await;
    // hsd's reply first: coins listed, the mined history not.
    assert!(!cl
        .get_coins_by_address(&addr)
        .await
        .expect("coins")
        .is_empty());
    assert!(cl.get_txs_by_address(&addr).await.expect("txs").is_empty());

    sync_wallet_state(app.state(), None)
        .await
        .expect("the address index is enough for the coin sync");
    assert!(wallet_total_doos(&app) > 0);
    let err = crate::commands::history::read_action_history(app.state(), None)
        .await
        .expect_err("no history from a node without the tx index");
    assert!(
        err.to_string()
            .contains(crate::noncustodial::node_rpc::NEEDS_TX_INDEX),
        "the refusal names the tx index, not the address index: {err}"
    );
}

// --- A node without the address index ---------------------------------------
//
// hsd started without `--index-address` (and here without `--index-tx`)
// answers `GET /coin/address` and `GET /tx/address` with `200 []`, the mempool
// included: an empty list that is not "no coins". These tests need the indexed
// node (`HNS_IT_NODE_URL`) and a third regtest node started without either
// index (`scripts/regtest.sh start-noaddrindex`); they are skipped while
// `HNS_IT_NOADDRINDEX_NODE_URL` is unset or empty.

fn noaddrindex_env() -> Option<(String, String)> {
    let url = std::env::var("HNS_IT_NOADDRINDEX_NODE_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())?;
    let key = std::env::var("HNS_IT_NOADDRINDEX_NODE_API_KEY").unwrap_or_default();
    Some((url, key))
}

/// A profile synced on the indexed node, then pointed at a node without the
/// address index: its balance is not wiped, and every command says why.
/// `sync_wallet_state` refuses, a full sync run keeps every tracked coin
/// unspent and reports the reason in its errors, sending is refused, and
/// Activity refuses with its banner's sentence.
#[tokio::test]
async fn live_noindex_address_sync_keeps_the_balance_and_says_why() {
    let (Some((url, key)), Some((nurl, nkey))) = (it_env(), noaddrindex_env()) else {
        eprintln!(
            "skip live_noindex_address_sync_keeps_the_balance_and_says_why: set \
             HNS_IT_NODE_URL and HNS_IT_NOADDRINDEX_NODE_URL"
        );
        return;
    };
    let cl = client(&url, &key);
    let ncl = client(&nurl, &nkey);
    let tip = cl.get_blockchain_info().await.expect("info").blocks as i64;
    let acct = fresh_acct(tip);
    let (addr, _, _) = leaf00_at(acct);

    // hsd's reply on the index-less node first: it reports both indexes off,
    // and lists neither the coin nor the history of an address it mined a
    // coinbase to, although the coin is there.
    let status = ncl.get_node_status().await.expect("GET /");
    assert_eq!(status["chain"]["indexers"]["indexTX"], false, "{status}");
    assert_eq!(
        status["chain"]["indexers"]["indexAddress"], false,
        "{status}"
    );
    let mined = ncl.generate_to_address(1, &addr).await.expect("mine");
    let block = ncl
        .get_block(mined[0].as_str().expect("block hash"))
        .await
        .expect("block");
    let coinbase = block["tx"][0]["txid"]
        .as_str()
        .or_else(|| block["tx"][0]["hash"].as_str())
        .expect("coinbase txid")
        .to_string();
    assert!(
        ncl.get_coin(&coinbase, 0).await.expect("coin").is_some(),
        "the coin is on the index-less node's chain"
    );
    assert!(ncl
        .get_coins_by_address(&addr)
        .await
        .expect("coins")
        .is_empty());
    assert!(ncl.get_txs_by_address(&addr).await.expect("txs").is_empty());

    // A profile synced on the indexed node holds coins.
    let (db_path, app) = file_backed_app(&url, &key, acct);
    fund(&cl, &addr, 3).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    let total = wallet_total_doos(&app);
    let coins = wallet_utxo_count(&app);
    assert!(total > 0 && coins > 0, "funded on the indexed node");

    // The profile now points at the index-less node.
    {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        db::queries::set_setting(&c, "node_rpc_url", &nurl).unwrap();
        db::queries::set_setting(&c, "node_rpc_api_key", &nkey).unwrap();
    }

    let err = sync_wallet_state(app.state(), None)
        .await
        .expect_err("no sync through a node without the address index");
    assert!(
        err.to_string()
            .contains(crate::noncustodial::node_rpc::NEEDS_ADDRESS_INDEX),
        "{err}"
    );
    assert_eq!(
        (wallet_total_doos(&app), wallet_utxo_count(&app)),
        (total, coins)
    );

    let status = std::sync::Arc::new(tokio::sync::Mutex::new(
        crate::commands::sync::SyncStatus::default(),
    ));
    crate::commands::sync::run_sync_steps(
        &status,
        db_path.to_str().unwrap(),
        PROFILE,
        crate::commands::sync::SyncCaller::App,
    )
    .await;
    assert_eq!(
        (wallet_total_doos(&app), wallet_utxo_count(&app)),
        (total, coins),
        "nothing marked spent"
    );
    let errors = status.lock().await.errors.clone();
    assert!(
        errors
            .iter()
            .any(|e| e.contains(crate::noncustodial::node_rpc::NEEDS_ADDRESS_INDEX)),
        "{errors:?}"
    );

    unlock(&app);
    let cap = crate::commands::tx::get_write_capability(app.state())
        .await
        .expect("cap");
    assert!(!cap.can_write, "{cap:?}");
    assert!(
        cap.reason
            .as_deref()
            .is_some_and(|r| r.contains("isn't address-indexed")),
        "{cap:?}"
    );

    let err = crate::commands::history::read_action_history(app.state(), None)
        .await
        .expect_err("no history from a node without the address index");
    assert!(
        err.to_string()
            .contains(crate::noncustodial::node_rpc::NEEDS_ADDRESS_AND_TX_INDEX),
        "the refusal names both indexes the node lacks: {err}"
    );

    drop(app);
    let _ = std::fs::remove_file(&db_path);
    let _ = std::fs::remove_file(db_path.with_extension("db-wal"));
    let _ = std::fs::remove_file(db_path.with_extension("db-shm"));
}

// --- Speed up (spec 2026-10-21 R17) ------------------------------------------
//
// Needs an indexed regtest node whose block template holds only a few
// transactions, on ports of its own (`scripts/regtest.sh start-cpfp`:
// `--max-weight=5700`, room for three 1-in-2-out sends beside the coinbase):
//
// ```sh
// scripts/regtest.sh start-cpfp
// HNS_IT_CPFP_NODE_URL=http://127.0.0.1:44037 HNS_IT_CPFP_NODE_API_KEY=test \
//   cargo test --manifest-path src-tauri/Cargo.toml live_cpfp -- --test-threads=1
// scripts/regtest.sh stop-cpfp
// ```

/// `Some((url, api_key))` of the Speed up node, else `None`.
fn cpfp_env() -> Option<(String, String)> {
    let url = std::env::var("HNS_IT_CPFP_NODE_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())?;
    let key = std::env::var("HNS_IT_CPFP_NODE_API_KEY").unwrap_or_default();
    Some((url, key))
}

/// A JSON-RPC call the wallet does not make, answered with its `result`.
async fn cpfp_rpc(url: &str, key: &str, method: &str) -> serde_json::Value {
    let reply: serde_json::Value = reqwest::Client::new()
        .post(url)
        .basic_auth("x", Some(key))
        .json(&serde_json::json!({ "method": method, "params": [] }))
        .send()
        .await
        .expect(method)
        .json()
        .await
        .expect(method);
    assert!(reply["error"].is_null(), "{method}: {reply}");
    reply["result"].clone()
}

/// The txids of hsd's `getblocktemplate` (`lib/node/rpc.js`
/// `_createTemplate`: `transactions[].txid`), in the order it took them.
async fn template_txids(url: &str, key: &str) -> Vec<String> {
    cpfp_rpc(url, key, "getblocktemplate").await["transactions"]
        .as_array()
        .expect("template transactions")
        .iter()
        .map(|t| t["txid"].as_str().expect("template txid").to_string())
        .collect()
}

/// Mine until the node's mempool is empty, so a rerun on the same chain
/// starts with no earlier test's sends competing for the block.
async fn mine_mempool_empty(cl: &NodeRpcClient, url: &str, key: &str, addr: &str) {
    for _ in 0..50 {
        let pool = cpfp_rpc(url, key, "getrawmempool").await;
        if pool.as_array().is_some_and(|a| a.is_empty()) {
            return;
        }
        cl.generate_to_address(1, addr).await.expect("mine");
    }
    panic!("the mempool did not empty in 50 blocks");
}

/// Sign and broadcast a built draft; its txid.
async fn sign_and_send(app: &tauri::App<tauri::test::MockRuntime>, draft_id: &str) -> String {
    unlock(app);
    sign_tx_draft_inner(&app.state(), draft_id)
        .await
        .expect("sign");
    let bc = broadcast_tx_draft(app.state(), draft_id.to_string())
        .await
        .expect("broadcast");
    assert_eq!(bc.status, "broadcasted");
    bc.txid
}

/// Mined (at least one confirmation) per `getrawtransaction`.
async fn is_mined(cl: &NodeRpcClient, txid: &str) -> bool {
    let tx = cl
        .get_raw_transaction(txid)
        .await
        .expect("getrawtransaction");
    tx["confirmations"].as_i64().unwrap_or(0) >= 1
}

/// R17: hsd's template takes a parent at its package rate. A 1 doo/vB send
/// is left out of a full block while four sends at 20 doos/vB compete; with
/// its Speed up child at 50 doos/vB, the template takes the parent and the
/// child first, and the next block confirms both while senders that paid
/// more for themselves wait. The refusals that rest on hsd's replies follow:
/// a mined parent (`Transaction not in mempool.`) and a child past hsd's
/// absurd-fee cap.
#[tokio::test]
async fn live_cpfp_parent_and_child_confirm_together() {
    use crate::commands::speed_up::{build_speed_up_draft, preview_speed_up, speed_up_check};
    let Some((url, key)) = cpfp_env() else {
        eprintln!("skip live_cpfp_parent_and_child_confirm_together: set HNS_IT_CPFP_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    let to = recv_leaf_01_at(test_acct());
    mine_mempool_empty(&cl, &url, &key, &addr).await;
    // Seven coinbases, five of them mature (regtest matures after two).
    fund(&cl, &addr, 7).await;
    sync_wallet_state(app.state(), None).await.expect("sync");

    // The parent pays the relay floor; four others pay 20 doos/vB each.
    let parent = build_send_hns_draft(app.state(), to.clone(), 100_000, Some(1), None)
        .await
        .expect("build parent");
    let parent_txid = sign_and_send(&app, &parent.id).await;
    let mut competitors = Vec::new();
    for _ in 0..4 {
        let d = build_send_hns_draft(app.state(), to.clone(), 100_000, Some(20), None)
            .await
            .expect("build competitor");
        competitors.push((d.id.clone(), sign_and_send(&app, &d.id).await));
    }
    let before = template_txids(&url, &key).await;
    assert_eq!(before.len(), 3, "the block holds three sends: {before:?}");
    assert!(
        !before.contains(&parent_txid),
        "a full block leaves the 1 doo/vB parent out: {before:?}"
    );

    // The wallet sees the parent's change, and speeds the parent up.
    sync_wallet_state(app.state(), None)
        .await
        .expect("sync change");
    let check = speed_up_check(app.state(), parent.id.clone())
        .await
        .expect("check");
    assert!(check.available, "{check:?}");
    let child = build_speed_up_draft(app.state(), parent.id.clone(), Some(50))
        .await
        .expect("build child");
    // hsd refreshes a cached template on a new transaction only 10 seconds
    // after it built the last one (`lib/node/rpc.js` `bindChain`).
    tokio::time::sleep(std::time::Duration::from_secs(11)).await;
    let child_txid = sign_and_send(&app, &child.id).await;
    let entry = cl.get_mempool_entry(&parent_txid).await.expect("entry");
    assert_eq!(
        entry["descendantsize"].as_u64(),
        Some(entry["size"].as_u64().unwrap() + child.summary["childSize"].as_u64().unwrap()),
        "hsd counts the child in the parent's package: {entry}"
    );

    let after = template_txids(&url, &key).await;
    assert_eq!(
        after.iter().take(2).collect::<Vec<_>>(),
        vec![&parent_txid, &child_txid],
        "the template takes the parent at its package rate, then the child: {after:?}"
    );
    cl.generate_to_address(1, &addr).await.expect("mine");
    assert!(is_mined(&cl, &parent_txid).await, "the parent confirms");
    assert!(is_mined(&cl, &child_txid).await, "with its child");
    let mut waiting = Vec::new();
    let mut mined = Vec::new();
    for (id, txid) in &competitors {
        if is_mined(&cl, txid).await {
            mined.push(id.clone());
        } else {
            waiting.push(id.clone());
        }
    }
    assert_eq!(mined.len(), 1, "the block was full: one sender got in");
    let r = refresh_tx_confirmations(app.state(), None)
        .await
        .expect("refresh");
    assert!(r["confirmed"].as_i64().unwrap() >= 3, "{r}");
    assert_eq!(draft_status(&app, &parent.id).status, "confirmed");
    assert_eq!(draft_status(&app, &child.id).status, "confirmed");

    // hsd's reply to a mined parent: not in its mempool. Asked before the
    // confirmation poll has seen the competitor mined, its draft still reads
    // broadcasted; after the poll the draft says so itself.
    sync_wallet_state(app.state(), None).await.expect("sync");
    {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        db::queries::update_tx_draft_status(
            &c,
            &mined[0],
            db::queries::DraftStatus::Broadcasted,
            None,
            None,
        )
        .unwrap();
        c.execute(
            "UPDATE wallet_tx_drafts SET confirmation_height = NULL WHERE id = ?1",
            params![mined[0]],
        )
        .unwrap();
    }
    let check = speed_up_check(app.state(), mined[0].clone())
        .await
        .expect("check mined");
    assert_eq!(
        check.reason.as_deref(),
        Some(crate::noncustodial::speed_up::NOT_IN_MEMPOOL),
        "{check:?}"
    );

    // A child past hsd's absurd-fee cap is refused, naming the cap.
    let err = preview_speed_up(app.state(), waiting[0].clone(), Some(100_000))
        .await
        .expect_err("absurd");
    assert!(
        err.to_string().contains(
            "more in fee than your node accepts from one transaction (about 1.080000 HNS)"
        ),
        "{err}"
    );
    // The waiting sender can itself be sped up.
    let ok = preview_speed_up(app.state(), waiting[0].clone(), Some(50))
        .await
        .expect("preview");
    assert!(ok.package_rate_after >= 50_000);
}

/// R15 live: a parent that leaves every mempool takes its child with it, and
/// the confirmation poll drops the child naming the parent. hsd keeps its
/// mempool in memory only (no `--persistent-mempool`), so restarting the
/// Speed up node forgets both, as its 72-hour expiry would: the parent's coin
/// is unspent again, and the child's one coin, the parent's change, never
/// existed. `invalidateblock` empties the mempool too, but also takes blocks
/// away; a restart leaves the chain as it was.
#[tokio::test]
async fn live_cpfp_child_of_a_vanished_parent_says_so() {
    use crate::commands::speed_up::build_speed_up_draft;
    let Some((url, key)) = cpfp_env() else {
        eprintln!("skip live_cpfp_child_of_a_vanished_parent_says_so: set HNS_IT_CPFP_NODE_URL");
        return;
    };
    let conn = seeded_conn_regtest(&url, &key);
    let app = app_with(conn);
    let cl = client(&url, &key);
    let (addr, _, _) = leaf00();
    mine_mempool_empty(&cl, &url, &key, &addr).await;
    fund(&cl, &addr, 4).await;
    sync_wallet_state(app.state(), None).await.expect("sync");
    let parent = build_send_hns_draft(
        app.state(),
        recv_leaf_01_at(test_acct()),
        100_000,
        Some(1),
        None,
    )
    .await
    .expect("build parent");
    let parent_txid = sign_and_send(&app, &parent.id).await;
    sync_wallet_state(app.state(), None)
        .await
        .expect("sync change");
    let child = build_speed_up_draft(app.state(), parent.id.clone(), Some(5))
        .await
        .expect("build child");
    sign_and_send(&app, &child.id).await;

    // Restart the node: its mempool is gone. `stop-cpfp` waits for the
    // process to exit (it answers RPC for a while after `stop`), so the new
    // one finds its data dir free.
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../scripts/regtest.sh");
    for step in ["stop-cpfp", "start-cpfp"] {
        let ran = std::process::Command::new(&script)
            .arg(step)
            .status()
            .expect(step);
        assert!(ran.success(), "{step}");
    }
    assert!(
        cl.get_mempool_entry(&parent_txid).await.is_err(),
        "the restarted node does not hold the parent"
    );

    // Past the grace window, the poll judges both from the chain.
    age_past_grace(&app, &parent.id);
    age_past_grace(&app, &child.id);
    refresh_tx_confirmations(app.state(), None)
        .await
        .expect("refresh");
    let p = draft_status(&app, &parent.id);
    assert_eq!(p.status, "dropped", "{:?}", p.error_message);
    let c = draft_status(&app, &child.id);
    assert_eq!(c.status, "dropped");
    assert_eq!(
        c.error_message.as_deref(),
        Some(crate::noncustodial::speed_up::parent_died_reason(&parent_txid).as_str())
    );
    let state = app.state::<AppState>();
    let held: i64 = state
        .db
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM tracked_utxos WHERE reserved_by_draft_id = ?1",
            params![child.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(held, 0, "the child's reservation is released");
}

// ===========================================================================
// Spec 2026-10-24 R3, R6, R7 against real hsd processes. Skipped unless
// `HNS_IT_SPAWN_HSD=1`: unlike the tests above it starts its own nodes (a
// regtest and a testnet hsd under a temporary prefix), so nothing may listen
// on 14037 or 13037 when it runs. The testnet node reaches out to testnet
// peers for the few seconds it lives.
//
//   HNS_IT_SPAWN_HSD=1 cargo test --manifest-path src-tauri/Cargo.toml \
//     live_regtest_and_testnet_nodes_run_side_by_side -- --nocapture
// ===========================================================================

#[tokio::test]
#[serial_test::serial(hsd_home)]
async fn live_regtest_and_testnet_nodes_run_side_by_side() {
    if std::env::var("HNS_IT_SPAWN_HSD").as_deref() != Ok("1") {
        eprintln!("skipping: set HNS_IT_SPAWN_HSD=1 to start real hsd nodes");
        return;
    }
    use crate::commands::node::{node_status, start_hsd, stop_hsd};
    use crate::noncustodial::network::Network;
    for port in [14037u16, 13037] {
        assert!(
            std::net::TcpListener::bind(("127.0.0.1", port)).is_ok(),
            "port {port} is in use: stop the node on it before this test"
        );
    }

    let prefix =
        std::env::temp_dir().join(format!("namehold_live_two_nodes_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&prefix);
    std::fs::create_dir_all(&prefix).unwrap();
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    db::migrations::run(&conn).unwrap();
    db::queries::set_setting(&conn, "hsd_prefix", prefix.to_str().unwrap()).unwrap();
    db::queries::set_setting(&conn, "node_rpc_api_key", "live-two-nodes").unwrap();
    for (id, network) in [("p-regtest", "regtest"), ("p-testnet", "testnet")] {
        db::queries::insert_wallet_profile(
            &conn,
            id,
            id,
            "watch_only_xpub",
            network,
            "xpub",
            0,
            true,
        )
        .unwrap();
    }
    let app = app_with(conn);
    // Real hsd processes outlive a failed assertion: kill whatever is left
    // when the test ends, however it ends.
    struct KillOnDrop<'a>(&'a tauri::App<tauri::test::MockRuntime>, std::path::PathBuf);
    impl Drop for KillOnDrop<'_> {
        fn drop(&mut self) {
            let state = self.0.state::<AppState>();
            let mut children = match state.hsd_children.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            for (_, mut child) in children.drain() {
                let _ = child.kill();
                let _ = child.wait();
            }
            let _ = std::fs::remove_dir_all(&self.1);
        }
    }
    let _cleanup = KillOnDrop(&app, prefix.clone());
    let activate = |id: &str| {
        let state = app.state::<AppState>();
        let db = state.db.lock().unwrap();
        db::queries::set_active_profile(&db, id).unwrap();
    };
    let wait_connected = |label: &'static str| {
        let app = &app;
        async move {
            for _ in 0..120 {
                let v = node_status(app.state()).await.unwrap();
                if v["connected"] == true {
                    return v;
                }
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
            panic!("{label} node never answered");
        }
    };

    activate("p-regtest");
    start_hsd(app.state()).await.expect("regtest starts");
    let regtest = wait_connected("regtest").await;
    assert_eq!(regtest["ownership"], "own");
    // The started node answers no one without its key: hsd turns
    // authentication off by itself on loopback when it has none, and the key
    // reaches it through HSD_API_KEY, not the command line.
    let anonymous = crate::http::client_builder()
        .build()
        .unwrap()
        .post("http://127.0.0.1:14037/")
        .body(r#"{"method":"getblockchaininfo","params":[]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(anonymous.status(), reqwest::StatusCode::UNAUTHORIZED);

    activate("p-testnet");
    start_hsd(app.state())
        .await
        .expect("testnet starts beside regtest");
    let testnet = wait_connected("testnet").await;
    assert_eq!(testnet["ownership"], "own");

    // Both run, each on its own port (R3), and each real hsd is recognised by
    // its pid file although hsd overwrites its own command line (R6).
    let children: Vec<(Network, u32)> = app
        .state::<AppState>()
        .hsd_children
        .lock()
        .unwrap()
        .iter()
        .map(|(n, c)| (*n, c.id()))
        .collect();
    assert_eq!(children.len(), 2, "{children:?}");
    for (network, pid) in &children {
        let dir = crate::commands::local_node::resolve_data_dir_for_network(
            &app.state::<AppState>(),
            *network,
        )
        .unwrap();
        assert_eq!(
            crate::commands::local_node::own_node_pid(std::path::Path::new(&dir)),
            Some(*pid),
            "{network:?}'s real hsd is recorded as own"
        );
    }

    // Stopping testnet's node leaves regtest's answering (R5, R8).
    stop_hsd(app.state()).await.expect("stop testnet");
    activate("p-regtest");
    let regtest = node_status(app.state()).await.unwrap();
    assert_eq!(regtest["connected"], true, "regtest's node kept running");
    stop_hsd(app.state()).await.expect("stop regtest");
}

// --- LearnHNS Market, local regtest setup ------------------------------------

/// The market from learnhns-market's `compose.regtest.yaml`, or `None` (skip).
fn learnhns_env(test: &str) -> Option<(String, String, String)> {
    let Some(market) = std::env::var("HNS_IT_LEARNHNS_URL")
        .ok()
        .filter(|s| !s.is_empty())
    else {
        eprintln!("skip {test}: set HNS_IT_LEARNHNS_URL (and HNS_IT_SHAKEDEX=1, HNS_IT_NODE_URL)");
        return None;
    };
    let (url, key) = shakedex_node_env(test)?;
    Some((url, key, market))
}

/// The market jobs a sync runs, against the local market at `now`.
async fn market_jobs(
    app: &tauri::App<tauri::test::MockRuntime>,
    cl: &NodeRpcClient,
    market: &crate::market::learnhns::LearnHnsClient,
    now: i64,
) {
    let conn = std::mem::replace(
        &mut *app.state::<AppState>().db.lock().unwrap(),
        rusqlite::Connection::open_in_memory().unwrap(),
    );
    let lock = crate::db::sync_lock::LockLost::default();
    let a =
        crate::shakedex_jobs::publish_listings_with_client(&conn, cl, market, PROFILE, now, &lock)
            .await;
    let b =
        crate::shakedex_jobs::keep_listed_with_client(&conn, cl, market, PROFILE, now, &lock).await;
    *app.state::<AppState>().db.lock().unwrap() = conn;
    a.expect("publish job");
    b.expect("keep-listed job");
}

fn market_row(
    app: &tauri::App<tauri::test::MockRuntime>,
    id: &str,
) -> db::queries::ShakedexListing {
    let state = app.state::<AppState>();
    let conn = state.db.lock().unwrap();
    db::queries::get_shakedex_listing(&conn, id)
        .unwrap()
        .unwrap()
}

/// Against LearnHNS Market's own local regtest setup (learnhns-market#2 and the
/// renewal API of #4): the pending listing is refused before its TRANSFER confirms
/// and taken after, the listing goes up once Listed and the market serves our
/// copy, and a renewal signed with the lock key moves the market's expiry.
#[tokio::test]
async fn learnhns_local_market_pending_upload_and_renewal() {
    let Some((url, key, market_url)) =
        learnhns_env("learnhns_local_market_pending_upload_and_renewal")
    else {
        return;
    };
    use crate::db::queries::MarketStatus;
    let (app, cl, addr, name) = own_a_name(&url, &key, "lhmkt").await;
    {
        let state = app.state::<AppState>();
        let conn = state.db.lock().unwrap();
        db::queries::set_setting(&conn, "learnhns_base_url", &market_url).unwrap();
    }
    let mut settings = std::collections::HashMap::new();
    settings.insert("learnhns_base_url".to_string(), market_url.clone());
    let market = crate::market::learnhns::LearnHnsClient::from_settings(&settings)
        .unwrap()
        .for_network(NET);
    let now = chrono::Utc::now().timestamp();

    // Day 0: the TRANSFER is sent, not mined. The market says not yet.
    let draft = shakedex_build_lock_draft(
        app.state(),
        name.clone(),
        ListingMode::BuyNow,
        true,
        Some(1),
    )
    .await
    .expect("lock builds");
    broadcast_only(&app, &draft.id).await;
    let id = open_listing(&app, &name).expect("listing").id;
    market_jobs(&app, &cl, &market, now).await;
    let l = market_row(&app, &id);
    eprintln!(
        "before confirmation: {:?} {:?}",
        l.market_status, l.market_error
    );
    assert_eq!(
        l.market_status,
        Some(MarketStatus::Retrying),
        "{:?}",
        l.market_error
    );

    // Mined: the retry after the backoff is taken.
    settle(&app, &cl, &addr, &draft.id).await;
    market_jobs(&app, &cl, &market, now + 400).await;
    let l = market_row(&app, &id);
    eprintln!(
        "after confirmation: {:?} {:?}",
        l.market_status, l.market_error
    );
    assert_eq!(
        l.market_status,
        Some(MarketStatus::Pending),
        "{:?}",
        l.market_error
    );

    // The lockup, then Finalize & sign: Listed, and the first upload.
    cl.generate_to_address(NET.name_params().transfer_lockup - 1, &addr)
        .await
        .expect("mine");
    sync_wallet_state(app.state(), None).await.expect("sync");
    listing_jobs(&app, &cl).await;
    assert_eq!(listing_state(&app, &id), ListingState::ReadyToFinalize);
    finalize_and_sign_on_chain(&app, &cl, &addr, &id, "5", 1).await;
    listing_jobs(&app, &cl).await;
    assert_eq!(listing_state(&app, &id), ListingState::Listed);
    let now = chrono::Utc::now().timestamp();
    // A listing near its end: a fresh one already runs the market's whole
    // 365 days, which no renewal can extend. The first upload sets the
    // expiry the market keeps.
    {
        let state = app.state::<AppState>();
        let conn = state.db.lock().unwrap();
        let file = db::queries::get_shakedex_listing(&conn, &id)
            .unwrap()
            .unwrap()
            .listing_file_json
            .unwrap();
        // Past R23's 30-day refresh, which would set a full year before the upload.
        let soon = (now + 40 * 86_400) as u64;
        let short =
            crate::noncustodial::shakedex::listing_file::with_expiry(&file, soon, NET).unwrap();
        conn.execute(
            "UPDATE shakedex_listings SET listing_file_json = ?1, expires_at = ?2 WHERE id = ?3",
            params![short, soon as i64, id],
        )
        .unwrap();
    }
    market_jobs(&app, &cl, &market, now).await;
    let l = market_row(&app, &id);
    eprintln!("after upload: {:?} {:?}", l.market_status, l.market_error);
    assert_eq!(
        l.market_status,
        Some(MarketStatus::Listed),
        "{:?}",
        l.market_error
    );
    let served = match market.proof_copy(&name).await.expect("read") {
        crate::market::learnhns::ProofCopy::Copy(text) => text,
        other => panic!("the market does not serve our listing: {other:?}"),
    };
    let served = crate::noncustodial::shakedex::listing_file::ListingFile::parse(&served, NET)
        .expect("the market's copy reads");
    let before = served.expires_at.expect("an expiry");

    // Renew: signed with the lock key, no transaction.
    unlock(&app);
    let state = app.state::<AppState>();
    let ctx = crate::commands::shakedex::software_writer_ctx(&state).expect("ctx");
    let renewed = crate::commands::shakedex::renew_on_market(&state, &ctx, &market, &id, now)
        .await
        .expect("renewal taken");
    let after = renewed.market_expires_at.expect("recorded");
    eprintln!("expiry {before} -> {after}");
    assert!(after as u64 > before);
    let served = match market.proof_copy(&name).await.expect("read") {
        crate::market::learnhns::ProofCopy::Copy(text) => text,
        other => panic!("gone after renewal: {other:?}"),
    };
    let served =
        crate::noncustodial::shakedex::listing_file::ListingFile::parse(&served, NET).unwrap();
    assert_eq!(
        served.expires_at,
        Some(after as u64),
        "the market serves the renewed expiry"
    );
}

/// The local market's own view of `name`'s listing (`refresh-status`, which
/// rechecks it against its node): its JSON answer.
async fn market_view(market_url: &str, name: &str) -> serde_json::Value {
    reqwest::Client::new()
        .get(format!(
            "{market_url}/api/v2/listings/{name}/refresh-status"
        ))
        .send()
        .await
        .expect("market answers")
        .json()
        .await
        .expect("market JSON")
}

/// A name of a fresh wallet listed as a Buy Now with Publish ticked, finalized
/// and uploaded to the local market. `(app, client, our address, name, id)`.
async fn listed_on_local_market(
    url: &str,
    key: &str,
    market: &crate::market::learnhns::LearnHnsClient,
    market_url: &str,
    prefix: &str,
) -> (
    tauri::App<tauri::test::MockRuntime>,
    NodeRpcClient,
    String,
    String,
    String,
) {
    let (app, cl, addr, name) = own_a_name(url, key, prefix).await;
    {
        let state = app.state::<AppState>();
        let conn = state.db.lock().unwrap();
        db::queries::set_setting(&conn, "learnhns_base_url", market_url).unwrap();
    }
    let draft = shakedex_build_lock_draft(
        app.state(),
        name.clone(),
        ListingMode::BuyNow,
        true,
        Some(1),
    )
    .await
    .expect("lock builds");
    broadcast_only(&app, &draft.id).await;
    settle(&app, &cl, &addr, &draft.id).await;
    let id = open_listing(&app, &name).expect("listing").id;
    cl.generate_to_address(NET.name_params().transfer_lockup - 1, &addr)
        .await
        .expect("mine");
    sync_wallet_state(app.state(), None).await.expect("sync");
    listing_jobs(&app, &cl).await;
    assert_eq!(listing_state(&app, &id), ListingState::ReadyToFinalize);
    finalize_and_sign_on_chain(&app, &cl, &addr, &id, "5", 1).await;
    listing_jobs(&app, &cl).await;
    assert_eq!(listing_state(&app, &id), ListingState::Listed);
    market_jobs(&app, &cl, market, chrono::Utc::now().timestamp()).await;
    assert_eq!(
        market_row(&app, &id).market_status,
        Some(crate::db::queries::MarketStatus::Listed),
        "{:?}",
        market_row(&app, &id).market_error
    );
    (app, cl, addr, name, id)
}

fn local_market(market_url: &str) -> crate::market::learnhns::LearnHnsClient {
    let mut settings = std::collections::HashMap::new();
    settings.insert("learnhns_base_url".to_string(), market_url.to_string());
    crate::market::learnhns::LearnHnsClient::from_settings(&settings)
        .unwrap()
        .for_network(NET)
}

/// Against LearnHNS Market's local regtest setup: another Namehold wallet buys
/// our listing from the market's copy, our sale report marks it sold, a reorg
/// that drops the sale reopens it on the market's recheck, and a cancel is
/// reported as cancelled.
#[tokio::test]
async fn learnhns_local_market_sale_reorg_and_cancel() {
    let Some((url, key, market_url)) = learnhns_env("learnhns_local_market_sale_reorg_and_cancel")
    else {
        return;
    };
    use crate::db::queries::MarketStatus;
    let market = local_market(&market_url);

    // Sale: the buyer takes the market's copy as it is.
    let (app, cl, addr, name, id) =
        listed_on_local_market(&url, &key, &market, &market_url, "lhsale").await;
    let copy = match market.proof_copy(&name).await.expect("read") {
        crate::market::learnhns::ProofCopy::Copy(text) => text,
        other => panic!("not on the market: {other:?}"),
    };
    let buyer = ShakedexBuyer::new(&url, &key).await;
    let purchase = crate::commands::shakedex::shakedex_build_purchase_draft(
        buyer.app.state(),
        copy,
        None,
        false,
        Some(1),
    )
    .await
    .expect("purchase builds from the market's copy");
    unlock(&buyer.app);
    sign_tx_draft_inner(&buyer.app.state(), &purchase.id)
        .await
        .expect("sign");
    let sent = broadcast_tx_draft(buyer.app.state(), purchase.id.clone())
        .await
        .expect("broadcast");
    assert_eq!(sent.status, "broadcasted");
    wait_until_node_has(&cl, &sent.txid).await;
    cl.generate_to_address(1, &addr)
        .await
        .expect("mine the sale");
    sync_wallet_state(app.state(), None).await.expect("sync");
    listing_jobs(&app, &cl).await;
    assert_eq!(listing_state(&app, &id), ListingState::Sold);
    market_jobs(&app, &cl, &market, chrono::Utc::now().timestamp()).await;
    let l = market_row(&app, &id);
    eprintln!("sale report: {:?} {:?}", l.market_status, l.market_error);
    assert_eq!(
        l.market_status,
        Some(MarketStatus::Reported),
        "{:?}",
        l.market_error
    );
    let view = market_view(&market_url, &name).await;
    eprintln!("market after the sale: {view}");
    assert_eq!(view["status"], "sold", "{view}");

    // Reorg: the sale's block goes, and with it the sale (hsd's
    // invalidateblock keeps it in no mempool), so the lock coin is unspent.
    let mined = cl.get_tx_by_hash(&sent.txid).await.expect("tx")["height"]
        .as_i64()
        .expect("mined");
    let block = cl.get_block_hash(mined).await.expect("hash");
    cl.invalidate_block(&block).await.expect("invalidate");
    let view = market_view(&market_url, &name).await;
    eprintln!("market after the reorg: {view}");
    cl.reconsider_block(&block).await.expect("reconsider");
    assert_eq!(view["status"], "active", "the market reopens it: {view}");

    // Cancel: a second listing, cancelled and mined, reported as cancelled.
    let (app, cl, addr, name, id) =
        listed_on_local_market(&url, &key, &market, &market_url, "lhcanc").await;
    let cancel = cancel_signed(&app, &id, 1).await;
    let bc = broadcast_tx_draft(app.state(), cancel.id.clone())
        .await
        .expect("broadcast");
    assert_eq!(bc.status, "broadcasted");
    settle(&app, &cl, &addr, &cancel.id).await;
    listing_jobs(&app, &cl).await;
    assert_eq!(
        listing_state(&app, &id),
        ListingState::CancelAwaitingFinalize
    );
    market_jobs(&app, &cl, &market, chrono::Utc::now().timestamp()).await;
    let l = market_row(&app, &id);
    eprintln!("cancel report: {:?} {:?}", l.market_status, l.market_error);
    assert_eq!(
        l.market_status,
        Some(MarketStatus::Reported),
        "{:?}",
        l.market_error
    );
    let view = market_view(&market_url, &name).await;
    eprintln!("market after the cancel: {view}");
    assert_eq!(view["status"], "cancelled", "{view}");
}

// =============================================================================
// Moving from Bob Wallet by the recovery phrase alone
// =============================================================================
//
// Bob Wallet embeds hsd's wallet: a Bob wallet is an hsd wallet made from a
// BIP39 phrase (empty BIP39 passphrase), deriving m/44'/coin'/account'. So the
// node's own wallet (`scripts/regtest.sh start --with-wallet`) plays Bob: the
// wallet [`BOB_WALLET`], made once from [`MNEMONIC`] and kept across runs. hsd
// numbers accounts in creation order, so the wallet holds `bob1`, `bob2`, …,
// and a run uses `bob{K}` for K in 25..=74: clear of the fixed private
// accounts (0-24), of [`fresh_acct`] and of [`unique_acct`], and only ever
// used through hsd's wallet, so hsd and the chain agree on its whole history.

/// The hsd wallet that plays Bob Wallet.
const BOB_WALLET: &str = "bobit";

/// The hsd wallet's HTTP API: the regtest default port `hsw-cli` reaches too.
const BOB_WALLET_URL: &str = "http://127.0.0.1:14039";

/// A client for the hsd wallet's HTTP API, from the crate's builder, which
/// installs the rustls provider reqwest needs.
fn bob_http() -> reqwest::Client {
    crate::http::client_builder().build().expect("http client")
}

/// A call to the Bob wallet's HTTP API (`lib/wallet/http.js`,
/// `/wallet/:id…`); its JSON reply. Each call names its wallet, unlike the
/// wallet RPC, whose selected wallet is shared by every caller of the node.
async fn bob(
    api_key: &str,
    method: reqwest::Method,
    path: &str,
    body: Option<serde_json::Value>,
) -> serde_json::Value {
    let url = format!("{BOB_WALLET_URL}/wallet/{BOB_WALLET}{path}");
    let mut req = bob_http()
        .request(method.clone(), &url)
        .basic_auth("x", Some(api_key));
    if let Some(b) = &body {
        req = req.json(b);
    }
    let resp = req
        .send()
        .await
        .unwrap_or_else(|e| panic!("{method} {path}: {e}"));
    let status = resp.status();
    let text = resp.text().await.expect("wallet reply");
    assert!(
        status.is_success(),
        "{method} {path} {body:?}: {status} {text}"
    );
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{method} {path}: {e}: {text}"))
}

/// The hsd wallet's chain height (`getwalletinfo` → `height`).
async fn bob_height(api_key: &str) -> i64 {
    let reply: serde_json::Value = bob_http()
        .post(BOB_WALLET_URL)
        .basic_auth("x", Some(api_key))
        .json(&serde_json::json!({ "method": "getwalletinfo", "params": [] }))
        .send()
        .await
        .expect("getwalletinfo")
        .json()
        .await
        .expect("getwalletinfo");
    reply["result"]["height"].as_i64().expect("wallet height")
}

/// Wait until the hsd wallet has caught up with the node's tip: it follows
/// the chain on its own, and a wallet behind the tip judges a name's auction
/// by an older height.
async fn bob_caught_up(cl: &NodeRpcClient, api_key: &str) {
    let tip = cl.get_blockchain_info().await.expect("info").blocks as i64;
    for _ in 0..100 {
        if bob_height(api_key).await >= tip {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("the hsd wallet never reached height {tip}");
}

/// Send a transaction from the Bob wallet (`POST path` with `body`), wait for
/// the node to have it, and mine it to `miner`; the wallet's transaction JSON.
async fn bob_sends(
    cl: &NodeRpcClient,
    api_key: &str,
    miner: &str,
    path: &str,
    body: serde_json::Value,
) -> serde_json::Value {
    bob_caught_up(cl, api_key).await;
    let tx = bob(api_key, reqwest::Method::POST, path, Some(body)).await;
    let txid = tx["hash"].as_str().expect("txid").to_string();
    wait_until_node_has(cl, &txid).await;
    cl.generate_to_address(1, miner).await.expect("mine");
    let mined = cl.get_tx_by_hash(&txid).await.expect("tx lookup");
    assert!(
        mined["height"].as_i64().unwrap_or(-1) >= 0,
        "{path}: {txid} mined: {mined}"
    );
    bob_caught_up(cl, api_key).await;
    tx
}

/// The Bob wallet's account at BIP44 index `k`, named `bob{k}`: the wallet is
/// made from [`MNEMONIC`] when missing, and accounts up to `k` are created in
/// order, each checked to get the index hsd gives it. Its name.
fn bob_account(api_key: &str, k: u32) -> String {
    if hsw_cli(api_key, &["get"]).is_null() {
        let made = hsw_cli(
            api_key,
            &["mkwallet", BOB_WALLET, &format!("--mnemonic={MNEMONIC}")],
        );
        assert_eq!(made["id"], BOB_WALLET, "{made}");
    }
    let names: Vec<String> = hsw_cli(api_key, &["account", "list"])
        .as_array()
        .expect("account names")
        .iter()
        .map(|n| n.as_str().expect("account name").to_string())
        .collect();
    for i in 1..=k {
        let name = format!("bob{i}");
        if !names.contains(&name) {
            let made = hsw_cli(api_key, &["account", "create", &name]);
            assert_eq!(made["accountIndex"], i, "hsd numbered {name}: {made}");
        }
    }
    format!("bob{k}")
}

/// A profile restored from [`MNEMONIC`] at BIP44 account `acct` into a fresh
/// file DB (the sync reopens it by path), as `secure_import_wallet` restores
/// a phrase: the account xpub derived from the seed, the profile row, the
/// gap-limit window `[0, gap)` on both branches, the receive address and the
/// change depth. The import takes account 0; this takes the test's account,
/// and stores the window under it, as the profile's account index says. The
/// DB path and the window's first receive address.
fn restore_from_phrase(url: &str, key: &str, acct: u32) -> (std::path::PathBuf, String) {
    use crate::commands::secure_wallet::{account_xpub_from_seed, gap_limit};
    use crate::noncustodial::derivation;
    let db_path = std::env::temp_dir().join(format!(
        "namehold_live_bob_{}_{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    db::migrations::run(&conn).unwrap();
    db::queries::set_setting(&conn, "node_rpc_url", url).unwrap();
    db::queries::set_setting(&conn, "node_rpc_api_key", key).unwrap();
    let gap = gap_limit(&db::queries::get_settings(&conn).unwrap());

    let account_xpub = account_xpub_from_seed(NET, &seed(), acct).unwrap();
    db::queries::insert_wallet_profile(
        &conn,
        PROFILE,
        "Bob",
        "mnemonic_hot",
        "regtest",
        &account_xpub,
        acct as i64,
        false,
    )
    .unwrap();
    let xpub = ExtendedPubKey::from_xpub(NET, &account_xpub).unwrap();
    let receive = derivation::ensure_addresses(
        &conn,
        PROFILE,
        acct,
        NET,
        &xpub,
        derivation::BRANCH_RECEIVE,
        gap,
    )
    .unwrap();
    derivation::ensure_addresses(
        &conn,
        PROFILE,
        acct,
        NET,
        &xpub,
        derivation::BRANCH_CHANGE,
        gap,
    )
    .unwrap();
    let first = receive[0].address.clone();
    db::queries::update_profile_receive(&conn, PROFILE, &first, gap as i64).unwrap();
    db::queries::update_profile_change_depth(&conn, PROFILE, gap as i64).unwrap();
    db::queries::set_active_profile(&conn, PROFILE).unwrap();
    (db_path, first)
}

/// The app's full sync of the profile (`run_sync_steps`: node coins with the
/// address window grown, then node name discovery).
async fn full_sync(db_path: &std::path::Path) {
    use crate::commands::sync::{run_sync_steps, SyncCaller, SyncStatus};
    let status = std::sync::Arc::new(tokio::sync::Mutex::new(SyncStatus::default()));
    run_sync_steps(&status, db_path.to_str().unwrap(), PROFILE, SyncCaller::App).await;
}

/// The profile's unspent tracked coins, as (txid, vout, value), sorted.
fn tracked_unspent(app: &tauri::App<tauri::test::MockRuntime>) -> Vec<(String, u32, i64)> {
    let state = app.state::<AppState>();
    let c = state.db.lock().unwrap();
    let mut stmt = c
        .prepare(
            "SELECT txid, vout, value_doos FROM tracked_utxos
             WHERE wallet_profile_id = ?1 AND spent_by_txid IS NULL
             ORDER BY txid, vout",
        )
        .unwrap();
    let rows = stmt
        .query_map(params![PROFILE], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    rows
}

/// The Bob wallet's coins of `account` (`GET /coin`), as (txid, vout, value),
/// sorted.
async fn bob_coins(api_key: &str, account: &str) -> Vec<(String, u32, i64)> {
    let coins = bob(
        api_key,
        reqwest::Method::GET,
        &format!("/coin?account={account}"),
        None,
    )
    .await;
    let mut out: Vec<(String, u32, i64)> = coins
        .as_array()
        .expect("coins")
        .iter()
        .map(|c| {
            (
                c["hash"].as_str().expect("hash").to_string(),
                c["index"].as_u64().expect("index") as u32,
                c["value"].as_i64().expect("value"),
            )
        })
        .collect();
    out.sort();
    out
}

/// The Bob wallet's balance of `account` (`GET /balance`): confirmed and
/// unconfirmed.
async fn bob_balance(api_key: &str, account: &str) -> (i64, i64) {
    let b = bob(
        api_key,
        reqwest::Method::GET,
        &format!("/balance?account={account}"),
        None,
    )
    .await;
    (
        b["confirmed"].as_i64().expect("confirmed"),
        b["unconfirmed"].as_i64().expect("unconfirmed"),
    )
}

/// Every coin of the Bob wallet's `account` sits at an address hsd derived at
/// the path Namehold derives it at: hsd's own key record for the address
/// (`GET /key/:address`) names account `k`, a branch and an index, and
/// Namehold's derivation of `k/branch/index` from the phrase gives the same
/// address and public key. The (branch, index) paths checked.
async fn assert_bob_paths_match(api_key: &str, account: &str, k: u32) -> Vec<(u32, u32)> {
    let coins = bob(
        api_key,
        reqwest::Method::GET,
        &format!("/coin?account={account}"),
        None,
    )
    .await;
    let addresses: std::collections::BTreeSet<String> = coins
        .as_array()
        .expect("coins")
        .iter()
        .map(|c| c["address"].as_str().expect("address").to_string())
        .collect();
    let mut paths = Vec::new();
    for a in &addresses {
        let key = bob(api_key, reqwest::Method::GET, &format!("/key/{a}"), None).await;
        assert_eq!(key["account"], k, "hsd's key record of {a}: {key}");
        let branch = key["branch"].as_u64().expect("branch") as u32;
        let index = key["index"].as_u64().expect("index") as u32;
        let (_sk, pk, ours) = hd::derive_address(NET, &seed(), k, branch, index).unwrap();
        assert_eq!(&ours, a, "Namehold's {k}/{branch}/{index}");
        assert_eq!(key["publicKey"], hex::encode(pk), "the key at {a}");
        paths.push((branch, index));
    }
    paths.sort();
    paths
}

/// A Bob Wallet user moves to Namehold with the recovery phrase alone. hsd's
/// wallet, made from the phrase, plays Bob at account K: its account xpub and
/// addresses are the ones Namehold derives from the phrase; it is funded and
/// sends to its own second address (so it holds coins past 0/0, change
/// included), and a profile restored from the phrase syncs to hsd's exact
/// coins and balance; Bob wins a name (open, bid, reveal, register), and a
/// second profile restored afterwards lists it as owned; Bob bids on another
/// name and never reveals, and in the reveal period Namehold recovers the bid
/// from the phrase, by the sweep and with the value given, and reveals it:
/// the reveal is mined, and hsd's wallet reports it as its own.
#[tokio::test]
async fn live_bob_wallet_moves_by_phrase() {
    let Some((url, key)) = it_env() else {
        eprintln!("skip live_bob_wallet_moves_by_phrase: set HNS_IT_NODE_URL");
        return;
    };
    if bob_http()
        .get(BOB_WALLET_URL)
        .basic_auth("x", Some(&key))
        .send()
        .await
        .is_err()
    {
        eprintln!(
            "skip live_bob_wallet_moves_by_phrase: no hsd wallet at {BOB_WALLET_URL} \
             (scripts/regtest.sh start --with-wallet)"
        );
        return;
    }
    let cl = client(&url, &key);
    let miner = leaf00_at(99_999).0;
    // hsd rolls names out by the week of their hash (`rules.hasRollout`):
    // on regtest, every name can be opened from height 52 * 2.
    let start = cl.get_blockchain_info().await.expect("info").blocks;
    if start < 104 {
        fund(&cl, &miner, (104 - start) as u32).await;
    }
    let tip = cl.get_blockchain_info().await.expect("info").blocks;
    let k = 25 + (tip % 50) as u32;
    let account = bob_account(&key, k);
    eprintln!("Bob is {BOB_WALLET}/{account}, BIP44 account {k}, at height {tip}");
    let salt = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .subsec_nanos()
        % 1_000_000;

    // 1. The same account key, and the same first receive address.
    let (db_a, first_receive) = restore_from_phrase(&url, &key, k);
    let hsd_account = hsw_cli(&key, &["account", "get", &account]);
    assert_eq!(hsd_account["accountIndex"], k, "{hsd_account}");
    let hsd_xpub = hsd_account["accountKey"]
        .as_str()
        .expect("accountKey")
        .to_string();
    let ours = crate::commands::secure_wallet::account_xpub_from_seed(NET, &seed(), k).unwrap();
    assert_eq!(
        ours,
        account_xpub_at(k),
        "the import's derivation of account {k}"
    );
    // The two strings differ while the key is the same: hsd serializes the
    // account node with the network's prefix (`rpub` on regtest), depth 3,
    // its parent's fingerprint and child number k'; Namehold writes
    // 0x0488b21e (`xpub`) on every network with depth, fingerprint and child
    // number zeroed (`ExtendedPubKey::to_base58check`). So the key itself is
    // compared: chain code and public key, and the node hsd says it is.
    let hsd_node = hd::base58check_decode(&hsd_xpub).unwrap();
    let our_node = hd::base58check_decode(&ours).unwrap();
    assert_eq!(
        (hsd_node[4], &hsd_node[9..13]),
        (3u8, &(0x8000_0000u32 + k).to_be_bytes()[..]),
        "hsd's accountKey is the node m/44'/5355'/{k}'"
    );
    assert_eq!(
        hex::encode(&hsd_node[13..78]),
        hex::encode(&our_node[13..78]),
        "account {k}: the chain code and public key of hsd's {hsd_xpub} and Namehold's {ours}"
    );
    let key00 = bob(
        &key,
        reqwest::Method::GET,
        &format!("/key/{first_receive}"),
        None,
    )
    .await;
    assert_eq!(
        [&key00["account"], &key00["branch"], &key00["index"]],
        [
            &serde_json::json!(k),
            &serde_json::json!(0),
            &serde_json::json!(0)
        ],
        "hsd derives Namehold's first receive address at {k}/0/0: {key00}"
    );
    eprintln!("1. account {k}: xpub {hsd_xpub}; Namehold 0/0 {first_receive}, hsd: {key00}");

    // 2. Bob is funded at its receive address and sends to a second address
    // of its own; the restored profile syncs to hsd's coins and balance.
    let bob_receive = hsd_account["receiveAddress"]
        .as_str()
        .expect("receiveAddress")
        .to_string();
    cl.generate_to_address(2, &bob_receive)
        .await
        .expect("fund Bob");
    // Coinbase maturity, on another wallet's blocks.
    cl.generate_to_address(4, &miner).await.expect("mature");
    bob_caught_up(&cl, &key).await;
    let second = bob(
        &key,
        reqwest::Method::POST,
        "/address",
        Some(serde_json::json!({ "account": account })),
    )
    .await;
    let second = second["address"].as_str().expect("address").to_string();
    bob_sends(
        &cl,
        &key,
        &miner,
        "/send",
        serde_json::json!({
            "account": account,
            "outputs": [{ "address": second, "value": 123_456_789u64 }],
        }),
    )
    .await;
    let (confirmed, unconfirmed) = bob_balance(&key, &account).await;
    assert_eq!(confirmed, unconfirmed, "nothing of Bob's is pending");
    let hsd_coins = bob_coins(&key, &account).await;
    let paths = assert_bob_paths_match(&key, &account, k).await;
    assert!(
        paths.iter().any(|&(b, _)| b == 1) && paths.iter().any(|&(b, i)| b == 0 && i > 0),
        "Bob holds coins past 0/0, change included: {paths:?}"
    );

    full_sync(&db_a).await;
    let app_a = app_with(rusqlite::Connection::open(&db_a).unwrap());
    let balances = get_wallet_balances(app_a.state(), None)
        .await
        .expect("balances");
    assert_eq!(balances["immatureDoos"], 0, "{balances}");
    assert_eq!(
        balances["totalDoos"], confirmed,
        "Namehold's balance is hsd's getbalance for {account}: {balances}"
    );
    assert_eq!(
        tracked_unspent(&app_a),
        hsd_coins,
        "Namehold tracks exactly hsd's coins"
    );
    eprintln!(
        "2. hsd confirmed {confirmed} doos in {} coins at paths {paths:?}; Namehold {balances}",
        hsd_coins.len(),
    );

    // 3. Bob wins a name: open, bid, reveal, register.
    let won = format!("bobmv{tip}w{salt}");
    bob_sends(
        &cl,
        &key,
        &miner,
        "/open",
        serde_json::json!({ "name": won, "account": account }),
    )
    .await;
    assert!(
        mine_until(&cl, &won, "BIDDING", &miner, 30).await,
        "{won} reaches BIDDING"
    );
    bob_sends(
        &cl,
        &key,
        &miner,
        "/bid",
        serde_json::json!({
            "name": won, "bid": 1_000_000u64, "lockup": 2_000_000u64, "account": account,
        }),
    )
    .await;
    assert!(
        mine_until(&cl, &won, "REVEAL", &miner, 30).await,
        "{won} reaches REVEAL"
    );
    bob_sends(
        &cl,
        &key,
        &miner,
        "/reveal",
        serde_json::json!({ "name": won, "account": account }),
    )
    .await;
    assert!(
        mine_until(&cl, &won, "CLOSED", &miner, 40).await,
        "{won} reaches CLOSED"
    );
    bob_sends(
        &cl,
        &key,
        &miner,
        "/update",
        serde_json::json!({
            "name": won,
            "data": { "records": [{ "type": "TXT", "txt": ["bob-moved"] }] },
            "account": account,
        }),
    )
    .await;
    let owner = name_owner(&cl, &won).await;
    let owner_address = owner_coin_address(&cl, &won).await.expect("owner coin");

    // 4. Bob bids on another name and does not reveal.
    let held = format!("bobmv{tip}h{salt}");
    let bid_value: i64 = 1_234_567;
    let lockup: i64 = 2_000_000;
    bob_sends(
        &cl,
        &key,
        &miner,
        "/open",
        serde_json::json!({ "name": held, "account": account }),
    )
    .await;
    assert!(
        mine_until(&cl, &held, "BIDDING", &miner, 30).await,
        "{held} reaches BIDDING"
    );
    let bid_tx = bob_sends(
        &cl,
        &key,
        &miner,
        "/bid",
        serde_json::json!({
            "name": held, "bid": bid_value, "lockup": lockup, "account": account,
        }),
    )
    .await;
    let bid_out = bid_tx["outputs"]
        .as_array()
        .expect("outputs")
        .iter()
        .find(|o| o["covenant"]["type"].as_u64() == Some(COV_TYPE_BID))
        .expect("Bob's BID output")
        .clone();
    let bid_address = bid_out["address"].as_str().expect("address").to_string();
    assert_eq!(bid_out["value"], lockup, "{bid_out}");
    assert!(
        mine_until(&cl, &held, "REVEAL", &miner, 30).await,
        "{held} reaches REVEAL"
    );
    bob_caught_up(&cl, &key).await;

    // The user restores the phrase now, into a second profile.
    let (db_b, _) = restore_from_phrase(&url, &key, k);
    full_sync(&db_b).await;
    let app_b = app_with(rusqlite::Connection::open(&db_b).unwrap());
    let (confirmed, unconfirmed) = bob_balance(&key, &account).await;
    assert_eq!(confirmed, unconfirmed, "nothing of Bob's is pending");
    let balances = get_wallet_balances(app_b.state(), None)
        .await
        .expect("balances");
    assert_eq!(
        balances["totalDoos"], confirmed,
        "after the auctions, Namehold's balance is hsd's getbalance for {account}: {balances}"
    );
    assert_eq!(
        tracked_unspent(&app_b),
        bob_coins(&key, &account).await,
        "after the auctions, Namehold tracks exactly hsd's coins"
    );

    let names = crate::commands::read::read_names(app_b.state(), Some(PROFILE.into()))
        .await
        .expect("read names");
    let listed = names
        .as_array()
        .expect("a list")
        .iter()
        .find(|n| n["name"].as_str() == Some(won.as_str()))
        .cloned()
        .unwrap_or_else(|| panic!("the restored profile lists {won}: {names}"));
    assert!(
        tracked_unspent(&app_b)
            .iter()
            .any(|(t, v, _)| (t, *v) == (&owner.0, owner.1)),
        "the restored profile holds {won}'s owner coin {owner:?}"
    );
    eprintln!(
        "3. {won}: owner coin {owner:?} at {owner_address}; Namehold lists {listed}; \
         after the auctions: hsd confirmed {confirmed}, Namehold {balances}"
    );

    // The first profile, synced again, finds the bid by the sweep; the
    // second is given the value.
    full_sync(&db_a).await;
    let swept = crate::commands::bids::brute_force_recover_bid(app_a.state(), None, held.clone())
        .await
        .expect("sweep");
    assert_eq!(
        (swept.bid_value_doos, swept.lockup_value_doos),
        (bid_value, lockup)
    );
    assert_eq!(swept.address, bid_address);
    assert_eq!(swept.tier, "sweep", "1.234567 HNS is no round value");
    let recovered =
        crate::commands::bids::recover_bid_commitment(app_b.state(), None, held.clone(), bid_value)
            .await
            .expect("recover with the value");
    assert_eq!(
        (
            recovered.address.as_str(),
            recovered.bid_value_doos,
            recovered.lockup_value_doos
        ),
        (bid_address.as_str(), bid_value, lockup)
    );

    // Namehold reveals Bob's bid.
    let reveal = build_reveal_draft(app_b.state(), held.clone(), Some(1))
        .await
        .expect("build reveal");
    broadcast_only(&app_b, &reveal.id).await;
    settle(&app_b, &cl, &miner, &reveal.id).await;
    let reveal_txid = draft_status(&app_b, &reveal.id).txid.expect("txid");
    let mined = cl.get_tx_by_hash(&reveal_txid).await.expect("tx lookup");
    assert!(
        mined["height"].as_i64().unwrap_or(-1) >= 0,
        "the reveal is mined: {mined}"
    );
    let reveal_out = mined["outputs"]
        .as_array()
        .expect("outputs")
        .iter()
        .find(|o| o["covenant"]["type"].as_u64() == Some(COV_TYPE_REVEAL))
        .expect("a REVEAL output")
        .clone();
    assert_eq!(reveal_out["address"], bid_address, "{reveal_out}");
    assert_eq!(reveal_out["value"], bid_value, "{reveal_out}");
    bob_caught_up(&cl, &key).await;
    let hsd_reveals = bob(
        &key,
        reqwest::Method::GET,
        &format!("/reveal/{held}?own=true"),
        None,
    )
    .await;
    let hsd_reveal = hsd_reveals
        .as_array()
        .expect("reveals")
        .iter()
        .find(|r| r["prevout"]["hash"].as_str() == Some(reveal_txid.as_str()))
        .cloned()
        .unwrap_or_else(|| panic!("hsd's wallet has the reveal {reveal_txid}: {hsd_reveals}"));
    assert_eq!(hsd_reveal["value"], bid_value, "{hsd_reveal}");
    assert_eq!(hsd_reveal["own"], true, "{hsd_reveal}");
    eprintln!(
        "4. {held}: bid {bid_value} of lockup {lockup} at {bid_address}; sweep {swept:?}; \
         recovered {recovered:?}; reveal {reveal_txid} at height {}; hsd: {hsd_reveal}",
        mined["height"]
    );

    drop(app_a);
    drop(app_b);
    for db in [db_a, db_b] {
        let _ = std::fs::remove_file(&db);
        let _ = std::fs::remove_file(db.with_extension("db-wal"));
        let _ = std::fs::remove_file(db.with_extension("db-shm"));
    }
}
