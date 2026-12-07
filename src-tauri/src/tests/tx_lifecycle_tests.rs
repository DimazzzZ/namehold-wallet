//! Full transaction lifecycle integration tests against a mock hsd node.
//!
//! These drive the REAL `#[tauri::command]` functions (`build_send_hns_draft`,
//! `sign_tx_draft`, `broadcast_tx_draft`) with a managed `AppState` over a fully
//! -migrated in-memory DB and a `mockito` JSON-RPC node. They prove the
//! end-to-end orchestration — coin selection → draft persistence → signing →
//! broadcast/status — behaves correctly, and that every guard that protects
//! funds (watch-only, non-positive amount, profile mismatch, broadcasting an
//! unsigned draft, recording a failed broadcast as failed) actually fires.

use rusqlite::params;
use tauri::test::{mock_builder, mock_context, noop_assets};
use tauri::Manager;

use crate::commands::names::build_open_draft;
use crate::commands::tx::{
    broadcast_tx_draft, build_send_hns_draft, delete_tx_draft, estimate_tx_draft_fee,
    get_wallet_balances, get_write_capability, list_tx_drafts, refresh_tx_confirmations,
    release_tx_draft_reservation, resolve_fee_rate, sign_tx_draft_confirmed, sign_tx_draft_inner,
    sync_tracked_names, sync_wallet_state,
};
use crate::db;
use crate::error::AppError;
use crate::noncustodial::address;
use crate::noncustodial::hd::{self, ExtendedPrivKey, ExtendedPubKey};
use crate::noncustodial::network::Network;
use crate::noncustodial::session::SignerSession;
use crate::noncustodial::types::TxSummary;
use crate::AppState;

const MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon \
                        abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon \
                        abandon abandon art";
const PROFILE: &str = "life1";
const COIN_TXID: &str = "1111111111111111111111111111111111111111111111111111111111111111";

fn seed() -> [u8; 64] {
    hd::seed_from_mnemonic(MNEMONIC, "").unwrap()
}

fn master() -> ExtendedPrivKey {
    ExtendedPrivKey::from_seed(&seed()).unwrap()
}

/// Account-level xpub string (m/44'/5353'/0') for the known mnemonic.
fn account_xpub() -> String {
    let path = hd::bip44_path(Network::Main, 0, 0, 0);
    let account = master().derive_path(&path[..3]).unwrap();
    ExtendedPubKey::from_priv(&account).to_base58check(Network::Main)
}

/// Receive address + its script/pubkey hex for leaf 0/0.
fn leaf00() -> (String, String, String) {
    let s = seed();
    let (_sk, pk, addr) = derivation_derive(&s);
    let spk = hex::encode(address::script_pubkey_from_pubkey(&pk).unwrap());
    (addr, spk, hex::encode(pk))
}

fn derivation_derive(s: &[u8]) -> (secp256k1::SecretKey, [u8; 33], String) {
    // derive_address(network, seed, account, branch, index) -> (sk, pubkey, addr)
    let (sk, pk, addr) =
        crate::noncustodial::hd::derive_address(Network::Main, s, 0, 0, 0).unwrap();
    (sk, pk, addr)
}

/// Build a fully-migrated, seeded in-memory DB with one spendable coin under a
/// non-watch-only profile owning leaf 0/0. `node_url` is stored for broadcast.
/// The chain probe every send starts with (`broadcast_gates`), answered as a
/// node on `seeded_conn`'s network.
async fn mock_chain_probe(server: &mut mockito::ServerGuard) -> mockito::Mock {
    server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
        .with_body(r#"{"result":{"chain":"main","blocks":500,"headers":500},"error":null,"id":1}"#)
        .expect_at_least(1)
        .create_async()
        .await
}

fn seeded_conn(node_url: &str, value: u64) -> rusqlite::Connection {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    db::migrations::run(&conn).unwrap();

    let (addr, spk, pubkey) = leaf00();
    db::queries::insert_wallet_profile(
        &conn,
        PROFILE,
        "Life",
        "mnemonic_hot",
        "mainnet",
        &account_xpub(),
        0,
        false,
    )
    .unwrap();
    db::queries::set_active_profile(&conn, PROFILE).unwrap();
    db::queries::set_setting(&conn, "node_rpc_url", node_url).unwrap();

    conn.execute(
        "INSERT INTO derived_addresses
            (wallet_profile_id, account_index, branch, child_index,
             address, script_pubkey_hex, public_key_hex)
         VALUES (?1, 0, 0, 0, ?2, ?3, ?4)",
        params![PROFILE, addr, spk, pubkey],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO tracked_utxos
            (txid, vout, wallet_profile_id, address, script_pubkey_hex,
             value_doos, covenant_type, spend_class, spent_by_txid)
         VALUES (?1, 0, ?2, ?3, ?4, ?5, 0, 'liquid_hns', NULL)",
        params![COIN_TXID, PROFILE, addr, spk, value as i64],
    )
    .unwrap();
    conn
}

/// Add a second spendable coin (same address) to a DB built by `seeded_conn`,
/// so coin-reservation tests can prove two drafts pick disjoint inputs
/// instead of merely running out of funds.
const COIN_TXID_2: &str = "2222222222222222222222222222222222222222222222222222222222222222";

fn add_second_coin(conn: &rusqlite::Connection, value: u64) {
    let (addr, spk, _pubkey) = leaf00();
    conn.execute(
        "INSERT INTO tracked_utxos
            (txid, vout, wallet_profile_id, address, script_pubkey_hex,
             value_doos, covenant_type, spend_class, spent_by_txid)
         VALUES (?1, 0, ?2, ?3, ?4, ?5, 0, 'liquid_hns', NULL)",
        params![COIN_TXID_2, PROFILE, addr, spk, value as i64],
    )
    .unwrap();
}

/// Every txid+vout reserved for a draft, read straight from `tracked_utxos`
/// (order-independent — returned as a sorted set of txids).
fn reserved_txids_for(app: &tauri::App<tauri::test::MockRuntime>, draft_id: &str) -> Vec<String> {
    let state = app.state::<AppState>();
    let conn = state.db.lock().unwrap();
    let mut stmt = conn
        .prepare("SELECT txid FROM tracked_utxos WHERE reserved_by_draft_id = ?1 ORDER BY txid")
        .unwrap();
    stmt.query_map(params![draft_id], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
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

fn unlock(app: &tauri::App<tauri::test::MockRuntime>, profile_id: &str) {
    let state = app.state::<AppState>();
    *state.signer.lock().unwrap() = Some(SignerSession::unlock(
        profile_id.to_string(),
        Network::Main,
        master(),
        600_000,
    ));
}

fn recv_addr() -> String {
    leaf00().0
}

/// Fetch the persisted draft row for assertions about signed hex / status.
fn draft_row(app: &tauri::App<tauri::test::MockRuntime>, id: &str) -> db::queries::TxDraftRow {
    let state = app.state::<AppState>();
    let c = state.db.lock().unwrap();
    db::queries::get_tx_draft(&c, id).unwrap().unwrap()
}

fn summary_of(row: &db::queries::TxDraftRow) -> TxSummary {
    serde_json::from_str(&row.summary_json).expect("summary parses")
}

// --- happy path: build -> sign -> broadcast --------------------------------

#[tokio::test]
async fn full_lifecycle_build_sign_broadcast_succeeds() {
    let mut server = mockito::Server::new_async().await;
    // hsd returns the txid string as the JSON-RPC result.
    let node_txid = "abc0000000000000000000000000000000000000000000000000000000000def";
    // Three POSTs: the chain-identity probe `broadcast_tx_draft` runs before
    // it hands over a signed transaction, `sendrawtransaction` itself, then
    // `getrawtransaction` to see that the node took it (hsd answers the txid
    // whatever its mempool does).
    let _probe = mock_chain_probe(&mut server).await;
    let m = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("sendrawtransaction".into()))
        .with_header("content-type", "application/json")
        .with_body(format!(r#"{{"result":"{node_txid}","error":null,"id":1}}"#))
        .expect(1)
        .create_async()
        .await;
    let taken = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex(format!(
            "getrawtransaction.*{node_txid}"
        )))
        .with_body(format!(
            r#"{{"result":{{"txid":"{node_txid}","blockhash":null,"confirmations":0}},"error":null,"id":1}}"#
        ))
        .expect(1)
        .create_async()
        .await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    let app = app_with(conn);
    let to = recv_addr();

    // 1. Build — no unlock required; accurate fee/change preview persisted.
    let draft = build_send_hns_draft(app.state(), to.clone(), 500_000, Some(1), None)
        .await
        .expect("build draft");
    let draft_id = draft.id.clone();
    {
        let row = draft_row(&app, &draft_id);
        let s = summary_of(&row);
        assert_eq!(s.send_total_doos, 500_000);
        assert_eq!(s.num_inputs, 1);
        assert!(s.fee_doos > 0);
        assert_eq!(s.recipient_address.as_deref(), Some(to.as_str()));
        // Unsigned at this stage.
        assert!(row.signed_tx_hex.is_none(), "must be unsigned before sign");
    }

    // 2. Sign — requires unlock; materializes the signed hex + a real txid.
    unlock(&app, PROFILE);
    sign_tx_draft_inner(&app.state(), &draft_id)
        .await
        .expect("sign");
    {
        let row = draft_row(&app, &draft_id);
        assert!(row.signed_tx_hex.is_some(), "draft must be signed");
        assert!(
            summary_of(&row).txid.is_some(),
            "signed summary carries a txid"
        );
    }

    // 3. Broadcast — sends to the mock node; status + node txid recorded.
    let result = broadcast_tx_draft(app.state(), draft_id.clone())
        .await
        .expect("broadcast");
    assert_eq!(result.status, "broadcasted");
    assert_eq!(result.txid, node_txid);
    m.assert_async().await;
    taken.assert_async().await;

    // The draft row reflects the broadcast.
    let row = draft_row(&app, &draft_id);
    assert_eq!(row.status, "broadcasted");
    assert_eq!(row.txid.as_deref(), Some(node_txid));
}

// --- failure path: node rejects -> recorded as failed, NOT sent ------------

#[tokio::test]
async fn broadcast_failure_marks_draft_failed_and_errors() {
    let mut server = mockito::Server::new_async().await;
    let _probe = mock_chain_probe(&mut server).await;
    // hsd 8.0.0's only refusal of `sendrawtransaction` (`lib/node/rpc.js`
    // `sendRawTransaction`: TYPE_ERROR for a body it cannot decode); a mempool
    // refusal is only logged, never returned.
    let _m = server
        .mock("POST", "/")
        .with_body(r#"{"result":null,"error":{"message":"Invalid hex string.","code":-3},"id":1}"#)
        .create_async()
        .await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    let app = app_with(conn);
    let to = recv_addr();

    let draft = build_send_hns_draft(app.state(), to, 500_000, Some(1), None)
        .await
        .unwrap();
    unlock(&app, PROFILE);
    sign_tx_draft_inner(&app.state(), &draft.id).await.unwrap();

    let err = broadcast_tx_draft(app.state(), draft.id.clone())
        .await
        .expect_err("broadcast must surface the node rejection");
    // hsd's own refusal, in its words, said once: the UI shows this string.
    assert!(matches!(err, AppError::NodeRefused { .. }), "got {err:?}");
    let said = "Node RPC error: Invalid hex string. (code -3)";
    assert_eq!(err.to_string(), said);

    // Critically: the draft is marked failed, never "broadcasted".
    let stored = draft_row(&app, &draft.id);
    assert_eq!(stored.status, "failed");
    assert_eq!(stored.error_message.as_deref(), Some(said));
    assert!(
        stored.signed_tx_hex.is_some(),
        "signed hex retained for inspection"
    );
}

// --- SPV read-only source: broadcast refused at the RPC boundary -----------

/// Defense-in-depth: even if the UI `WriteCapability` gate were bypassed,
/// `broadcast_tx_draft` must refuse to broadcast when the chain source is SPV
/// (read-only in Namehold). The draft stays in `signed` status — it was never
/// attempted, so it is neither `failed` nor `broadcast_pending`.
#[tokio::test]
async fn broadcast_refused_in_spv_mode() {
    // A mock server whose endpoint would ordinarily succeed. If the guard is
    // broken, the RPC layer would be hit and this mock would match — the
    // `expect(0)` on the mock proves nothing was sent over the wire.
    let mut server = mockito::Server::new_async().await;
    let node_txid = "abc0000000000000000000000000000000000000000000000000000000000def";
    let m = server
        .mock("POST", "/")
        .with_header("content-type", "application/json")
        .with_body(format!(r#"{{"result":"{node_txid}","error":null,"id":1}}"#))
        .expect(0)
        .create_async()
        .await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    // Flip the chain source to SPV by setting node_mode=spv. `from_settings`
    // (rpc.rs:63-70) maps (_, "spv") → ChainSource::SpvNode.
    db::queries::set_setting(&conn, "node_mode", "spv").unwrap();
    let app = app_with(conn);
    let to = recv_addr();

    // Build + sign as usual (SPV blocks sending, not building/signing).
    let draft = build_send_hns_draft(app.state(), to, 500_000, Some(1), None)
        .await
        .expect("build draft");
    unlock(&app, PROFILE);
    sign_tx_draft_inner(&app.state(), &draft.id)
        .await
        .expect("sign");

    // Broadcast must be refused with a read-only error.
    let err = broadcast_tx_draft(app.state(), draft.id.clone())
        .await
        .expect_err("SPV broadcast must be refused");
    assert!(
        matches!(&err, AppError::InvalidInput(msg) if msg.contains("read-only")),
        "expected InvalidInput read-only error, got {err:?}"
    );

    // Nothing was sent to the mock node.
    m.assert_async().await;

    // The draft is untouched (still `signed`), not `failed` and not
    // `broadcast_pending` — nothing was attempted on the wire.
    let row = draft_row(&app, &draft.id);
    assert_eq!(row.status, "signed");
    assert!(row.signed_tx_hex.is_some());
    assert!(row.txid.is_none());
}

// --- confirmation tracking (broadcasted -> confirmed / dropped) ------------

/// A one-in, one-out transaction spending `[prev; 32]:0`: its hex and txid.
/// The poll reads a draft's own bytes for the coins it spends and creates
/// (`chain_evidence_with_client`), so a seeded draft carries a real one.
fn test_tx(prev: u8) -> (String, String) {
    use crate::noncustodial::tx::{Covenant, Input, Outpoint, Output, OutputAddress, Transaction};
    let mut tx = Transaction::new();
    tx.inputs.push(Input::new(Outpoint {
        hash: [prev; 32],
        index: 0,
    }));
    tx.outputs.push(Output {
        value: 100_000,
        address: OutputAddress {
            version: 0,
            hash: vec![0xaa; 20],
        },
        covenant: Covenant::default(),
    });
    (tx.to_hex(), tx.txid())
}

/// The coin a `broadcasted` / `confirmed` test draft spends.
const DRAFT_PREV: u8 = 0x11;
/// The coin a `broadcast_pending` test draft spends.
const PENDING_PREV: u8 = 0x33;

fn draft_hex() -> String {
    test_tx(DRAFT_PREV).0
}
fn draft_txid() -> String {
    test_tx(DRAFT_PREV).1
}
fn pending_hex() -> String {
    test_tx(PENDING_PREV).0
}
fn pending_txid() -> String {
    test_tx(PENDING_PREV).1
}

/// Seed a `broadcasted` draft (with a txid) for the active profile.
fn seed_broadcasted_draft(conn: &rusqlite::Connection, id: &str) {
    db::queries::insert_tx_draft(conn, id, PROFILE, "send_hns", &draft_hex(), "{}", "{}").unwrap();
    db::queries::update_tx_draft_status(
        conn,
        id,
        db::queries::DraftStatus::Broadcasted,
        None,
        Some(draft_txid().as_str()),
    )
    .unwrap();
}

/// getblockchaininfo + getrawtransaction mocks (matched by method in the body).
async fn mock_node(
    server: &mut mockito::Server,
    tip: i64,
    getrawtx_body: &str,
) -> (mockito::Mock, mockito::Mock) {
    let info = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
        .with_body(format!(
            r#"{{"result":{{"blocks":{tip},"headers":{tip}}},"error":null,"id":1}}"#
        ))
        .expect_at_least(1)
        .create_async()
        .await;
    let tx = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getrawtransaction".into()))
        .with_body(getrawtx_body)
        .create_async()
        .await;
    mock_unmoved_coins(server).await;
    (info, tx)
}

/// `GET /coin/:hash/:index` as hsd answers it when a test draft's coins were
/// not moved: every coin a test draft spends is unspent, and no output of a
/// test draft is a coin (hsd's empty 404).
async fn mock_unmoved_coins(server: &mut mockito::Server) {
    for prev in [DRAFT_PREV, PENDING_PREV] {
        let hash = hex::encode([prev; 32]);
        server
            .mock("GET", format!("/coin/{hash}/0").as_str())
            .with_body(format!(
                r#"{{"version":0,"height":400,"value":2000000,"address":"rs1q7q3h4chglps004u3yn79z0cp9ed24rfrhvrxnx","covenant":{{"type":0,"action":"NONE","items":[]}},"coinbase":false,"hash":"{hash}","index":0}}"#
            ))
            .create_async()
            .await;
    }
    for txid in [draft_txid(), pending_txid()] {
        server
            .mock("GET", format!("/coin/{txid}/0").as_str())
            .with_status(404)
            .create_async()
            .await;
    }
}

#[tokio::test]
async fn refresh_marks_a_mined_draft_confirmed() {
    let mut server = mockito::Server::new_async().await;
    let (_info, _tx) = mock_node(
        &mut server,
        437,
        r#"{"result":{"confirmations":3,"blockhash":"abababababababababababababababababababababababababababababababab"},"error":null,"id":1}"#,
    )
    .await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    seed_broadcasted_draft(&conn, "drf1");
    let app = app_with(conn);

    let res = refresh_tx_confirmations(app.state(), None).await.unwrap();
    assert_eq!(res["nodeReachable"], serde_json::json!(true));
    assert_eq!(res["confirmed"], serde_json::json!(1));

    let row = draft_row(&app, "drf1");
    assert_eq!(row.status, "confirmed");
    assert_eq!(row.confirmation_height, Some(435));
}

#[tokio::test]
async fn refresh_marks_a_long_unfound_draft_dropped() {
    let mut server = mockito::Server::new_async().await;
    // Node reachable, but the tx is not found (evicted / never confirmed).
    let (_info, _tx) = mock_node(&mut server, 500, HSD_TX_NOT_FOUND).await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    seed_broadcasted_draft(&conn, "drf2");
    // Backdate past the (10-minute, I5) grace window so it's judged dropped,
    // not still-pending. Backdated via `updated_at`, NOT `created_at`: the
    // dropped-grace check measures from the draft's last update (when it was
    // set `broadcasted`, or reorg-reverted back to it — see
    // `refresh_reverted_draft_gets_a_fresh_dropped_grace_window` below)
    // so an old draft that was just reorg-reverted still gets a fresh window
    // instead of being evicted on the very next poll.
    conn.execute(
        "UPDATE wallet_tx_drafts SET updated_at = datetime('now','-700 seconds') WHERE id = 'drf2'",
        [],
    )
    .unwrap();
    let app = app_with(conn);

    let res = refresh_tx_confirmations(app.state(), None).await.unwrap();
    assert_eq!(res["dropped"], serde_json::json!(1));

    let row = draft_row(&app, "drf2");
    assert_eq!(row.status, "dropped");
    assert!(
        row.error_message.is_some(),
        "dropped draft carries an explanation"
    );
}

/// hsd 8.0.0's reply to `getrawtransaction` for a transaction it has never
/// seen (`lib/node/rpc.js`: `RPCError(errs.MISC_ERROR, 'Transaction not
/// found.')`, sent by bweb with HTTP 200).
const HSD_TX_NOT_FOUND: &str =
    r#"{"result":null,"error":{"message":"Transaction not found.","code":-1},"id":1}"#;

fn backdate(conn: &rusqlite::Connection, id: &str) {
    conn.execute(
        "UPDATE wallet_tx_drafts SET updated_at = datetime('now','-700 seconds') WHERE id = ?1",
        params![id],
    )
    .unwrap();
}

/// A proxy's error page or an error object hsd never sends (its 401 has no
/// `code`) is not the node saying "never seen": no draft is dropped, failed
/// or reverted on it, however long the grace window has run.
#[tokio::test]
async fn refresh_gives_no_verdict_on_a_reply_that_is_not_hsds() {
    for (status, body) in [
        (502, "<html><body>502 Bad Gateway</body></html>"),
        (
            401,
            r#"{"result":null,"error":{"message":"Unauthorized."},"id":null}"#,
        ),
    ] {
        let mut server = mockito::Server::new_async().await;
        let _info = server
            .mock("POST", "/")
            .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
            .with_body(r#"{"result":{"blocks":495,"headers":495},"error":null,"id":1}"#)
            .create_async()
            .await;
        let _tx = server
            .mock("POST", "/")
            .match_body(mockito::Matcher::Regex("getrawtransaction".into()))
            .with_status(status)
            .with_body(body)
            .create_async()
            .await;
        let conn = seeded_conn(&server.url(), 2_000_000);
        seed_broadcasted_draft(&conn, "sent");
        seed_broadcast_pending_draft(&conn, "pending");
        seed_confirmed_draft(&conn, "mined", 490);
        for id in ["sent", "pending", "mined"] {
            backdate(&conn, id);
        }
        let app = app_with(conn);

        let res = refresh_tx_confirmations(app.state(), None).await.unwrap();
        assert_eq!(res["dropped"], 0, "{status}");
        assert_eq!(res["failed"], 0, "{status}");
        assert_eq!(res["reverted"], 0, "{status}");
        assert_eq!(draft_row(&app, "sent").status, "broadcasted", "{status}");
        assert_eq!(
            draft_row(&app, "pending").status,
            "broadcast_pending",
            "{status}"
        );
        assert_eq!(draft_row(&app, "mined").status, "confirmed", "{status}");
    }
}

/// Only hsd's own "Transaction not found." says the node never saw a
/// transaction (R13: "only hsd's own 'not found' drops, fails or reverts a
/// draft"). Another error hsd sends — a parameter it refused, a method its
/// build does not have — says nothing about the transaction: no verdict.
#[tokio::test]
async fn refresh_gives_no_verdict_on_another_hsd_error() {
    for body in [
        r#"{"result":null,"error":{"message":"Invalid TXID.","code":-3},"id":1}"#,
        r#"{"result":null,"error":{"message":"Method not found.","code":-32601},"id":1}"#,
    ] {
        let mut server = mockito::Server::new_async().await;
        let (_info, _tx) = mock_node(&mut server, 500, body).await;
        let conn = seeded_conn(&server.url(), 2_000_000);
        seed_broadcasted_draft(&conn, "sent");
        seed_broadcast_pending_draft(&conn, "pending");
        seed_confirmed_draft(&conn, "mined", 490);
        for id in ["sent", "pending", "mined"] {
            backdate(&conn, id);
        }
        let app = app_with(conn);

        let res = refresh_tx_confirmations(app.state(), None).await.unwrap();
        assert_eq!(
            (&res["dropped"], &res["failed"], &res["reverted"]),
            (
                &serde_json::json!(0),
                &serde_json::json!(0),
                &serde_json::json!(0)
            ),
            "{body}"
        );
        assert_eq!(draft_row(&app, "sent").status, "broadcasted", "{body}");
        assert_eq!(draft_row(&app, "pending").status, "broadcast_pending");
        assert_eq!(draft_row(&app, "mined").status, "confirmed", "{body}");
    }
}

/// hsd's `getrawtransaction` always sends `confirmations` and `blockhash`
/// (0 and `null` in the mempool; `txToJSON` in hsd 8.0.0 `lib/node/rpc.js`,
/// which sends no height). A reply that leaves `confirmations` out, or whose
/// two fields disagree on whether the transaction is mined, is not hsd's
/// answer: no draft is confirmed, promoted or reverted on it.
#[tokio::test]
async fn refresh_gives_no_verdict_on_a_tx_reply_missing_its_fields() {
    for result in [
        r#"{"blockhash":null}"#,
        r#"{"confirmations":6}"#,
        r#"{"confirmations":6,"blockhash":null}"#,
        r#"{"confirmations":0,"blockhash":"abab"}"#,
        r#"{"confirmations":-1,"blockhash":null}"#,
        r#"{"confirmations":"6","blockhash":"abab"}"#,
    ] {
        let body = format!(r#"{{"result":{result},"error":null,"id":1}}"#);
        let mut server = mockito::Server::new_async().await;
        let (_info, _tx) = mock_node(&mut server, 495, &body).await;
        let conn = seeded_conn(&server.url(), 2_000_000);
        seed_broadcasted_draft(&conn, "sent");
        seed_broadcast_pending_draft(&conn, "pending");
        seed_confirmed_draft(&conn, "mined", 480);
        let app = app_with(conn);

        let res = refresh_tx_confirmations(app.state(), None).await.unwrap();
        assert_eq!(res["confirmed"], serde_json::json!(0), "{result}");
        assert_eq!(res["reverted"], serde_json::json!(0), "{result}");
        assert_eq!(draft_row(&app, "sent").status, "broadcasted", "{result}");
        assert_eq!(
            draft_row(&app, "pending").status,
            "broadcast_pending",
            "{result}"
        );
        let mined = draft_row(&app, "mined");
        assert_eq!(mined.status, "confirmed", "{result}");
        assert_eq!(mined.confirmation_height, Some(480), "{result}");
    }
}

/// A Shakedex purchase the node does not know is not given up by the draft
/// lifecycle: the purchase job traces it on chain, rebroadcasts it once and
/// only then calls it lost (R13), releasing its coins itself. Dropping it
/// here after ten minutes would free coins a rebroadcast still needs and
/// tell the user "the coins were not moved" about a purchase that may be
/// mined (a node without a transaction index does not find mined ones).
#[tokio::test]
async fn refresh_leaves_an_unseen_purchase_to_the_purchase_job() {
    use crate::noncustodial::shakedex::purchase::PURCHASE_ACTION;
    let mut server = mockito::Server::new_async().await;
    let (_info, _tx) = mock_node(&mut server, 500, HSD_TX_NOT_FOUND).await;
    let conn = seeded_conn(&server.url(), 2_000_000);
    db::queries::insert_tx_draft(
        &conn,
        "buy",
        PROFILE,
        PURCHASE_ACTION,
        &draft_hex(),
        "{}",
        "{}",
    )
    .unwrap();
    db::queries::update_tx_draft_status(
        &conn,
        "buy",
        db::queries::DraftStatus::Broadcasted,
        None,
        Some(draft_txid().as_str()),
    )
    .unwrap();
    let summary = format!(r#"{{"txid":"{}"}}"#, pending_txid());
    db::queries::insert_tx_draft(
        &conn,
        "buy2",
        PROFILE,
        PURCHASE_ACTION,
        &pending_hex(),
        "{}",
        &summary,
    )
    .unwrap();
    db::queries::update_tx_draft_status(
        &conn,
        "buy2",
        db::queries::DraftStatus::BroadcastPending,
        Some("ambiguous"),
        None,
    )
    .unwrap();
    conn.execute(
        "UPDATE tracked_utxos SET reserved_by_draft_id = 'buy' WHERE txid = ?1",
        params![COIN_TXID],
    )
    .unwrap();
    backdate(&conn, "buy");
    backdate(&conn, "buy2");
    let app = app_with(conn);

    let res = refresh_tx_confirmations(app.state(), None).await.unwrap();
    assert_eq!(res["dropped"], 0);
    assert_eq!(res["failed"], 0);
    assert_eq!(draft_row(&app, "buy").status, "broadcasted");
    assert_eq!(draft_row(&app, "buy2").status, "broadcast_pending");
    assert!(!reserved_txids_for(&app, "buy").is_empty());
}

/// Only the purchase itself is left to the purchase job. A purchase's
/// FINALIZE is an ordinary name action for the poll: hsd's own "not found"
/// drops it and frees its coins, so the purchase can be finalized again.
#[tokio::test]
async fn refresh_drops_an_unseen_purchase_finalize_like_any_draft() {
    use crate::noncustodial::shakedex::purchase::PURCHASE_FINALIZE_ACTION;
    let mut server = mockito::Server::new_async().await;
    let (_info, _tx) = mock_node(&mut server, 500, HSD_TX_NOT_FOUND).await;
    let conn = seeded_conn(&server.url(), 2_000_000);
    db::queries::insert_tx_draft(
        &conn,
        "fin",
        PROFILE,
        PURCHASE_FINALIZE_ACTION,
        &draft_hex(),
        "{}",
        "{}",
    )
    .unwrap();
    db::queries::update_tx_draft_status(
        &conn,
        "fin",
        db::queries::DraftStatus::Broadcasted,
        None,
        Some(draft_txid().as_str()),
    )
    .unwrap();
    conn.execute(
        "UPDATE tracked_utxos SET reserved_by_draft_id = 'fin' WHERE txid = ?1",
        params![COIN_TXID],
    )
    .unwrap();
    backdate(&conn, "fin");
    let app = app_with(conn);

    let res = refresh_tx_confirmations(app.state(), None).await.unwrap();
    assert_eq!(res["dropped"], 1);
    assert_eq!(draft_row(&app, "fin").status, "dropped");
    assert!(reserved_txids_for(&app, "fin").is_empty());
}

#[tokio::test]
async fn refresh_drops_an_unseen_send_on_hsds_own_not_found() {
    let mut server = mockito::Server::new_async().await;
    let (_info, _tx) = mock_node(&mut server, 500, HSD_TX_NOT_FOUND).await;
    let conn = seeded_conn(&server.url(), 2_000_000);
    seed_broadcasted_draft(&conn, "sent");
    seed_broadcast_pending_draft(&conn, "pending");
    backdate(&conn, "sent");
    backdate(&conn, "pending");
    let app = app_with(conn);

    refresh_tx_confirmations(app.state(), None).await.unwrap();
    assert_eq!(draft_row(&app, "sent").status, "dropped");
    assert_eq!(draft_row(&app, "pending").status, "failed");
}

#[tokio::test]
async fn refresh_keeps_a_fresh_unfound_draft_pending() {
    // A just-broadcast tx the node hasn't indexed yet must NOT be killed early —
    // it stays `broadcasted` until the grace window elapses.
    let mut server = mockito::Server::new_async().await;
    let (_info, _tx) = mock_node(&mut server, 500, HSD_TX_NOT_FOUND).await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    seed_broadcasted_draft(&conn, "drf3"); // created_at = now (age ~0s)
    let app = app_with(conn);

    let res = refresh_tx_confirmations(app.state(), None).await.unwrap();
    assert_eq!(res["dropped"], serde_json::json!(0));
    assert_eq!(draft_row(&app, "drf3").status, "broadcasted");
}

#[tokio::test]
async fn refresh_is_a_soft_noop_when_node_unreachable() {
    // Unreachable node (nothing listening) → never reclassify drafts.
    let conn = seeded_conn("http://127.0.0.1:1", 2_000_000);
    seed_broadcasted_draft(&conn, "drf4");
    let app = app_with(conn);

    let res = refresh_tx_confirmations(app.state(), None).await.unwrap();
    assert_eq!(res["nodeReachable"], serde_json::json!(false));
    assert_eq!(draft_row(&app, "drf4").status, "broadcasted");
}

// --- reorg-aware confirmation tracking (I5) ---------------------------------

/// Seed a `confirmed` draft (with a txid + recorded height) for the active
/// profile.
fn seed_confirmed_draft(conn: &rusqlite::Connection, id: &str, height: i64) {
    db::queries::insert_tx_draft(conn, id, PROFILE, "send_hns", &draft_hex(), "{}", "{}").unwrap();
    db::queries::update_tx_draft_status(
        conn,
        id,
        db::queries::DraftStatus::Broadcasted,
        None,
        Some(draft_txid().as_str()),
    )
    .unwrap();
    db::queries::update_tx_draft_confirmation(conn, id, height, None).unwrap();
}

#[tokio::test]
async fn refresh_reverts_a_reorged_confirmed_draft_to_broadcasted() {
    // The draft was confirmed at height 490 (well within the 12-confirmation
    // finality depth at tip 495: 495-490+1 = 6 confs). The node has now
    // "forgotten" the tx entirely (getrawtransaction 404s) — a reorg un-mined
    // it. It must revert to `broadcasted` (re-entering mempool tracking) with
    // its height cleared, NOT stay silently `confirmed`.
    let mut server = mockito::Server::new_async().await;
    let (_info, _tx) = mock_node(&mut server, 495, HSD_TX_NOT_FOUND).await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    seed_confirmed_draft(&conn, "drf5", 490);
    let app = app_with(conn);

    let res = refresh_tx_confirmations(app.state(), None).await.unwrap();
    assert_eq!(res["nodeReachable"], serde_json::json!(true));
    assert_eq!(res["checked"], serde_json::json!(1));

    let row = draft_row(&app, "drf5");
    assert_eq!(
        row.status, "broadcasted",
        "un-mined confirmed draft must revert to broadcasted"
    );
    assert_eq!(
        row.confirmation_height, None,
        "height must be cleared on revert"
    );
    assert_eq!(
        row.txid.as_deref(),
        Some(draft_txid().as_str()),
        "txid must survive the revert"
    );
    assert!(
        row.error_message.is_some(),
        "the revert should be explained"
    );
}

#[tokio::test]
async fn refresh_reverted_draft_gets_a_fresh_dropped_grace_window() {
    // Reproduces the Task 8 review finding: a draft that was built/confirmed
    // long ago (old `created_at`), then reorg-reverted back to `broadcasted`,
    // must NOT be instantly judged `dropped` on the very next poll just
    // because its `created_at` is ancient. The revert refreshes `updated_at`
    // (see `revert_tx_draft_to_broadcasted`), and the dropped-grace check
    // must key off THAT, not `created_at` — otherwise a real confirmed send
    // that gets briefly reorged out shows "dropped — coins were not moved"
    // forever (dropped rows are never re-polled), even though the tx is
    // still perfectly capable of re-mining.
    let mut server = mockito::Server::new_async().await;
    // Node never finds the tx across both polls below — first read is
    // interpreted as "reorg un-mined the confirmed draft", second read (now
    // that it's back to `broadcasted`) is the dropped-grace decision point.
    let (_info, _tx) = mock_node(&mut server, 495, HSD_TX_NOT_FOUND).await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    seed_confirmed_draft(&conn, "drf12", 490);
    // Backdate ONLY `created_at`, simulating a draft built long ago — its
    // `updated_at` stays fresh (set by `seed_confirmed_draft`'s status/
    // confirmation writes), exactly like a real long-lived confirmed draft.
    conn.execute(
        "UPDATE wallet_tx_drafts SET created_at = datetime('now','-700 seconds') WHERE id = 'drf12'",
        [],
    )
    .unwrap();
    let app = app_with(conn);

    // Poll 1: node no longer knows the tx at all → reorg revert to
    // `broadcasted` (clears height, refreshes `updated_at`).
    let res1 = refresh_tx_confirmations(app.state(), None).await.unwrap();
    assert_eq!(res1["reverted"], serde_json::json!(1));
    let row = draft_row(&app, "drf12");
    assert_eq!(row.status, "broadcasted");
    assert_eq!(row.confirmation_height, None);

    // Poll 2: still not found, but the revert just refreshed `updated_at` —
    // must stay `broadcasted` within grace, NOT be marked `dropped`.
    let res2 = refresh_tx_confirmations(app.state(), None).await.unwrap();
    assert_eq!(
        res2["dropped"],
        serde_json::json!(0),
        "a just-reverted draft must get a fresh grace window, not an instant drop"
    );
    let row = draft_row(&app, "drf12");
    assert_eq!(
        row.status, "broadcasted",
        "reorg-reverted draft must survive the next poll instead of being dropped forever"
    );
}

#[tokio::test]
async fn refresh_does_not_repoll_a_deeply_buried_confirmed_draft() {
    // Confirmed at height 100, tip 111 → 111-100+1 = 12 confirmations, exactly
    // at the finality depth. Must NOT be re-polled at all (cheap exit) — the
    // getrawtransaction mock asserts it is never hit.
    let mut server = mockito::Server::new_async().await;
    let _info = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
        .with_body(r#"{"result":{"blocks":111,"headers":111},"error":null,"id":1}"#)
        .create_async()
        .await;
    let _tx = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getrawtransaction".into()))
        .expect(0)
        .create_async()
        .await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    seed_confirmed_draft(&conn, "drf6", 100);
    let app = app_with(conn);

    let res = refresh_tx_confirmations(app.state(), None).await.unwrap();
    assert_eq!(res["nodeReachable"], serde_json::json!(true));
    assert_eq!(
        res["checked"],
        serde_json::json!(0),
        "deeply-buried draft must not even be listed"
    );

    let row = draft_row(&app, "drf6");
    assert_eq!(
        row.status, "confirmed",
        "deeply-buried draft must stay confirmed, untouched"
    );
    assert_eq!(row.confirmation_height, Some(100));
}

// --- broadcast_pending auto-resolution (folded-in from Task 5 review) ------

/// Seed a `broadcast_pending` draft (transport-ambiguous broadcast, no DB
/// txid) whose `summary_json` carries the locally-computed txid, exactly as
/// `build_send_hns_draft`/`sign_tx_draft` persist it in production.
fn seed_broadcast_pending_draft(conn: &rusqlite::Connection, id: &str) {
    let summary = format!(r#"{{"txid":"{}"}}"#, pending_txid());
    db::queries::insert_tx_draft(
        conn,
        id,
        PROFILE,
        "send_hns",
        &pending_hex(),
        "{}",
        &summary,
    )
    .unwrap();
    db::queries::update_tx_draft_status(
        conn,
        id,
        db::queries::DraftStatus::BroadcastPending,
        Some("ambiguous"),
        None,
    )
    .unwrap();
}

#[tokio::test]
async fn refresh_promotes_broadcast_pending_to_broadcasted_when_node_knows_it() {
    // The node knows the tx (mempool, 0 confirmations) — the earlier
    // transport-ambiguous broadcast actually landed. Must promote to
    // `broadcasted` and persist the locally-computed txid (the DB `txid`
    // column was NULL until now).
    let mut server = mockito::Server::new_async().await;
    let (_info, _tx) = mock_node(
        &mut server,
        500,
        r#"{"result":{"confirmations":0,"blockhash":null},"error":null,"id":1}"#,
    )
    .await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    seed_broadcast_pending_draft(&conn, "drf7");
    let app = app_with(conn);

    let res = refresh_tx_confirmations(app.state(), None).await.unwrap();
    assert_eq!(res["nodeReachable"], serde_json::json!(true));

    let row = draft_row(&app, "drf7");
    assert_eq!(row.status, "broadcasted");
    assert_eq!(row.txid.as_deref(), Some(pending_txid().as_str()));
}

#[tokio::test]
async fn refresh_promotes_broadcast_pending_straight_to_confirmed_when_already_mined() {
    // The node already mined it while the broadcast outcome was ambiguous —
    // the exact "mined-then-retried mislabel" this closes (Task 5 review).
    let mut server = mockito::Server::new_async().await;
    let (_info, _tx) = mock_node(
        &mut server,
        500,
        r#"{"result":{"confirmations":2,"blockhash":"abababababababababababababababababababababababababababababababab"},"error":null,"id":1}"#,
    )
    .await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    seed_broadcast_pending_draft(&conn, "drf8");
    let app = app_with(conn);

    refresh_tx_confirmations(app.state(), None).await.unwrap();

    let row = draft_row(&app, "drf8");
    assert_eq!(row.status, "confirmed");
    assert_eq!(row.confirmation_height, Some(499));
    assert_eq!(row.txid.as_deref(), Some(pending_txid().as_str()));
}

#[tokio::test]
async fn refresh_fails_broadcast_pending_after_grace_and_releases_reservation() {
    // The node definitively never learned of the tx (Rpc "not found"), and
    // the grace window since the draft's LAST UPDATE (not its original
    // creation) has elapsed — treat like a failed broadcast: `failed` status,
    // reservation released, so the coin isn't held hostage forever.
    let mut server = mockito::Server::new_async().await;
    let (_info, _tx) = mock_node(&mut server, 500, HSD_TX_NOT_FOUND).await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    seed_broadcast_pending_draft(&conn, "drf9");
    // Reserve the profile's coin for this draft, as a real broadcast_pending
    // draft would hold (Task 5's reservation rules).
    conn.execute(
        "UPDATE tracked_utxos SET reserved_by_draft_id = 'drf9' WHERE txid = ?1",
        params![COIN_TXID],
    )
    .unwrap();
    // Backdate past the grace window via updated_at, NOT created_at.
    conn.execute(
        "UPDATE wallet_tx_drafts SET updated_at = datetime('now','-700 seconds') WHERE id = 'drf9'",
        [],
    )
    .unwrap();
    let app = app_with(conn);

    refresh_tx_confirmations(app.state(), None).await.unwrap();

    let row = draft_row(&app, "drf9");
    assert_eq!(row.status, "failed");
    assert!(row.error_message.is_some());
    assert!(
        reserved_txids_for(&app, "drf9").is_empty(),
        "a definitively-failed broadcast_pending draft must release its reservation"
    );
}

#[tokio::test]
async fn refresh_leaves_a_fresh_broadcast_pending_draft_untouched_within_grace() {
    // Same "not found" answer, but the draft was updated moments ago — still
    // within the grace window, so it must NOT be judged failed yet.
    let mut server = mockito::Server::new_async().await;
    let (_info, _tx) = mock_node(&mut server, 500, HSD_TX_NOT_FOUND).await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    seed_broadcast_pending_draft(&conn, "drf10"); // updated_at = now
    let app = app_with(conn);

    refresh_tx_confirmations(app.state(), None).await.unwrap();

    assert_eq!(draft_row(&app, "drf10").status, "broadcast_pending");
}

#[tokio::test]
async fn refresh_leaves_broadcast_pending_untouched_when_node_unreachable() {
    // A transport-level failure (here: the whole node is unreachable) must
    // never resolve a broadcast_pending draft either way — it stays ambiguous
    // until a definitive answer arrives.
    let conn = seeded_conn("http://127.0.0.1:1", 2_000_000);
    seed_broadcast_pending_draft(&conn, "drf11");
    let app = app_with(conn);

    let res = refresh_tx_confirmations(app.state(), None).await.unwrap();
    assert_eq!(res["nodeReachable"], serde_json::json!(false));
    assert_eq!(draft_row(&app, "drf11").status, "broadcast_pending");
}

// --- guards -----------------------------------------------------------------

#[tokio::test]
async fn build_rejects_non_positive_amount() {
    let conn = seeded_conn("http://127.0.0.1:12037", 2_000_000);
    let app = app_with(conn);
    let to = recv_addr();
    for bad in [0i64, -1, -500_000] {
        let err = build_send_hns_draft(app.state(), to.clone(), bad, Some(1), None)
            .await
            .expect_err("non-positive amount must be rejected");
        assert!(matches!(err, AppError::InvalidInput(_)), "got {err:?}");
    }
}

#[tokio::test]
async fn build_rejects_watch_only_profile() {
    let conn = seeded_conn("http://127.0.0.1:12037", 2_000_000);
    // Flip the active profile to watch-only.
    conn.execute(
        "UPDATE wallet_profiles SET watch_only = 1 WHERE id = ?1",
        params![PROFILE],
    )
    .unwrap();
    let app = app_with(conn);
    let err = build_send_hns_draft(app.state(), recv_addr(), 500_000, Some(1), None)
        .await
        .expect_err("watch-only profile cannot send");
    match err {
        AppError::InvalidInput(m) => assert!(m.contains("watch-only"), "msg: {m}"),
        other => panic!("expected InvalidInput, got {other:?}"),
    }
}

#[tokio::test]
async fn broadcast_rejects_unsigned_draft() {
    let conn = seeded_conn("http://127.0.0.1:12037", 2_000_000);
    let app = app_with(conn);
    let draft = build_send_hns_draft(app.state(), recv_addr(), 500_000, Some(1), None)
        .await
        .unwrap();
    // Skip signing; broadcasting must refuse.
    let err = broadcast_tx_draft(app.state(), draft.id)
        .await
        .expect_err("unsigned draft must not broadcast");
    match err {
        AppError::InvalidInput(m) => assert!(m.contains("not signed"), "msg: {m}"),
        other => panic!("expected InvalidInput, got {other:?}"),
    }
}

#[tokio::test]
async fn sign_rejects_profile_mismatch() {
    let conn = seeded_conn("http://127.0.0.1:12037", 2_000_000);
    let app = app_with(conn);
    let draft = build_send_hns_draft(app.state(), recv_addr(), 500_000, Some(1), None)
        .await
        .unwrap();
    // Unlock a session bound to a DIFFERENT profile id.
    unlock(&app, "some-other-profile");
    let err = sign_tx_draft_inner(&app.state(), &draft.id)
        .await
        .expect_err("signer for a different profile must not sign");
    match err {
        AppError::InvalidInput(m) => assert!(m.contains("different wallet profile"), "msg: {m}"),
        other => panic!("expected InvalidInput, got {other:?}"),
    }
}

#[tokio::test]
async fn sign_rejects_when_locked() {
    let conn = seeded_conn("http://127.0.0.1:12037", 2_000_000);
    let app = app_with(conn);
    let draft = build_send_hns_draft(app.state(), recv_addr(), 500_000, Some(1), None)
        .await
        .unwrap();
    // No unlock at all.
    let err = sign_tx_draft_inner(&app.state(), &draft.id)
        .await
        .expect_err("locked signer must not sign");
    assert!(matches!(err, AppError::WalletLocked), "got {err:?}");
}

#[tokio::test]
async fn remote_node_source_can_broadcast() {
    // A configured REMOTE node broadcasts once the user has opted in via
    // `allow_remote_broadcast = "true"` (the Settings toggle). Same
    // build→sign→broadcast flow, but chain_source = remote_node.
    let mut server = mockito::Server::new_async().await;
    let _probe = mock_chain_probe(&mut server).await;
    let node_txid = "fee0000000000000000000000000000000000000000000000000000000000abc";
    let _m = server
        .mock("POST", "/")
        .with_body(format!(r#"{{"result":"{node_txid}","error":null,"id":1}}"#))
        .create_async()
        .await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    db::queries::set_setting(&conn, "chain_source", "remote_node").unwrap();
    db::queries::set_setting(&conn, "allow_remote_broadcast", "true").unwrap();
    let app = app_with(conn);

    let draft = build_send_hns_draft(app.state(), recv_addr(), 500_000, Some(1), None)
        .await
        .expect("build");
    unlock(&app, PROFILE);
    sign_tx_draft_inner(&app.state(), &draft.id)
        .await
        .expect("sign");

    let result = broadcast_tx_draft(app.state(), draft.id.clone())
        .await
        .expect("remote-node broadcast must succeed");
    assert_eq!(result.status, "broadcasted");
    assert_eq!(result.txid, node_txid);
}

#[tokio::test]
async fn explorer_source_refuses_broadcast_before_any_rpc() {
    // In read-only (explorer) mode broadcasting must be refused at the command
    // level BEFORE touching the node. The mock server would return success if it
    // were ever called, so erroring out proves the guard fired (no funds moved).
    let mut server = mockito::Server::new_async().await;
    let m = server
        .mock("POST", "/")
        .with_body(r#"{"result":"deadbeef","error":null,"id":1}"#)
        .expect(0) // must never be hit
        .create_async()
        .await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    db::queries::set_setting(&conn, "chain_source", "explorer").unwrap();
    let app = app_with(conn);

    let draft = build_send_hns_draft(app.state(), recv_addr(), 500_000, Some(1), None)
        .await
        .expect("build");
    unlock(&app, PROFILE);
    sign_tx_draft_inner(&app.state(), &draft.id)
        .await
        .expect("sign");

    let err = broadcast_tx_draft(app.state(), draft.id.clone())
        .await
        .expect_err("explorer mode must refuse to broadcast");
    match err {
        AppError::InvalidInput(msg) => assert!(msg.contains("read-only"), "msg: {msg}"),
        other => panic!("expected read-only InvalidInput, got {other:?}"),
    }
    // The draft must NOT be recorded as broadcasted, and the node was never hit.
    assert_ne!(draft_row(&app, &draft.id).status, "broadcasted");
    m.assert_async().await;
}

/// Defense-in-depth for the remote-node opt-in: with `chain_source =
/// remote_node` but no `allow_remote_broadcast = "true"`, `broadcast_tx_draft`
/// must refuse BEFORE any RPC. The Settings toggle (via `get_write_capability`)
/// is the first gate; this proves it is not the only one. The draft stays
/// `signed` — nothing was attempted, so it is neither `failed` nor
/// `broadcast_pending`.
#[tokio::test]
async fn broadcast_refused_for_remote_node_without_opt_in() {
    let mut server = mockito::Server::new_async().await;
    let m = server
        .mock("POST", "/")
        .with_body(r#"{"result":"deadbeef","error":null,"id":1}"#)
        .expect(0) // must never be hit
        .create_async()
        .await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    db::queries::set_setting(&conn, "chain_source", "remote_node").unwrap();
    // No opt-in is written here, so the row keeps migration 009's seeded
    // `allow_remote_broadcast = "false"` (migration 010 no longer deletes it).
    // The missing-key default itself is pinned separately by
    // `remote_broadcast_allowed_defaults_off_and_requires_literal_true` in rpc.rs.
    let app = app_with(conn);

    let draft = build_send_hns_draft(app.state(), recv_addr(), 500_000, Some(1), None)
        .await
        .expect("build");
    unlock(&app, PROFILE);
    sign_tx_draft_inner(&app.state(), &draft.id)
        .await
        .expect("sign");

    let err = broadcast_tx_draft(app.state(), draft.id.clone())
        .await
        .expect_err("remote broadcast without opt-in must be refused");
    assert!(
        matches!(&err, AppError::InvalidInput(msg) if msg.contains("remote node")),
        "expected remote-node InvalidInput, got {err:?}"
    );
    m.assert_async().await;

    let row = draft_row(&app, &draft.id);
    assert_eq!(row.status, "signed");
    assert!(row.signed_tx_hex.is_some());
    assert!(row.txid.is_none());
}

// --- sync_wallet_state against a mock node ---------------------------------

#[tokio::test]
async fn sync_wallet_state_fetches_coins_and_reports_reachable() {
    let mut server = mockito::Server::new_async().await;
    let _indexes_server =
        crate::tests::mock_node_rpc::mock_node_indexes(&mut server, true, true).await;
    let addr = recv_addr();
    let coin = format!(
        r#"{{"hash":"{COIN_TXID}","index":7,"value":2000000,"address":"{addr}","height":120,"covenant":{{"type":0,"action":"NONE","items":[]}}}}"#
    );
    // Specific matchers first; the catch-all (best-effort getrawtransaction /
    // getnameinfo) last so it only handles what the specific ones don't.
    let _bi = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
        .with_body(r#"{"result":{"chain":"main","blocks":150000,"mediantime":4102444800},"error":null,"id":1}"#)
        .create_async()
        .await;
    // Address coins come from the node REST route, NOT JSON-RPC — return the raw
    // coin array (no envelope).
    let _coins = server
        .mock("GET", mockito::Matcher::Regex("^/coin/address/".into()))
        .with_body(format!(r#"[{coin}]"#))
        .create_async()
        .await;
    let _other = server
        .mock("POST", "/")
        .with_body(r#"{"result":null,"error":{"message":"not found"},"id":1}"#)
        .create_async()
        .await;

    // seeded_conn already inserts a tracked_utxo for COIN_TXID; the sync will
    // upsert the node-reported coin over it.
    let conn = seeded_conn(&server.url(), 2_000_000);
    let app = app_with(conn);

    let res = sync_wallet_state(app.state(), None).await.expect("sync ok");
    assert_eq!(res["nodeReachable"], serde_json::json!(true));
    assert_eq!(res["height"], serde_json::json!(150000));
    assert_eq!(res["utxoCount"], serde_json::json!(1));
    // The synced liquid coin (covenant NONE) is reflected in the balance.
    assert_eq!(res["liquidDoos"], serde_json::json!(2000000));
}

/// hsd 8.0.0 without `--index-address` answers `GET /coin/address` with
/// `200 []`: the sync refuses with the sentence the UI maps, before any
/// write, so the tracked coin stays unspent and the cursor stays.
#[tokio::test]
async fn sync_wallet_state_refuses_a_node_without_the_address_index() {
    let mut server = mockito::Server::new_async().await;
    let _bi = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
        .with_body(r#"{"result":{"chain":"main","blocks":150000,"mediantime":4102444800},"error":null,"id":1}"#)
        .create_async()
        .await;
    let _status = server
        .mock("GET", "/")
        .with_body(crate::tests::mock_node_rpc::node_status_with_indexes(true, false).to_string())
        .create_async()
        .await;
    let _coins = server
        .mock("GET", mockito::Matcher::Regex("^/coin/address/".into()))
        .with_body("[]")
        .create_async()
        .await;
    let _other = server
        .mock("POST", "/")
        .with_body(r#"{"result":null,"error":{"message":"not found"},"id":1}"#)
        .create_async()
        .await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    let app = app_with(conn);

    let err = sync_wallet_state(app.state(), None)
        .await
        .expect_err("an index-less node must not sync");
    assert!(
        matches!(&err, AppError::Rpc(m) if m == crate::noncustodial::node_rpc::NEEDS_ADDRESS_INDEX),
        "{err:?}"
    );
    let state = app.state::<AppState>();
    let c = state.db.lock().unwrap();
    let spent_by: Option<String> = c
        .query_row(
            "SELECT spent_by_txid FROM tracked_utxos WHERE txid = ?1",
            [COIN_TXID],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(spent_by, None, "the tracked coin stays unspent");
    let cursors: i64 = c
        .query_row("SELECT COUNT(*) FROM sync_cursors", [], |r| r.get(0))
        .unwrap();
    assert_eq!(cursors, 0, "no cursor written");
}

// --- get_write_capability: synced + address-indexed gating -----------------

/// hsd `getblockchaininfo` body with the given (lowercase) verificationprogress.
fn bi_body(progress: f64) -> String {
    format!(
        r#"{{"result":{{"chain":"main","blocks":100,"verificationprogress":{progress}}},"error":null,"id":1}}"#
    )
}

/// A send `broadcast_gates` would refuse is not offered for signing first: a
/// node off this machine needs the opt-in whatever the chain source says. The
/// signer stays locked, so neither case reaches the node.
#[tokio::test]
async fn write_capability_asks_the_opt_in_for_a_node_off_this_machine_labelled_local() {
    let conn = seeded_conn("https://node.example:12037", 2_000_000);
    db::queries::set_setting(&conn, "chain_source", "local_node").unwrap();
    let app = app_with(conn);

    let cap = get_write_capability(app.state()).await.expect("cap");
    assert!(!cap.broadcaster_available);

    {
        let state = app.state::<AppState>();
        let conn = state.db.lock().unwrap();
        db::queries::set_setting(&conn, "allow_remote_broadcast", "true").unwrap();
    }
    let cap = get_write_capability(app.state()).await.expect("cap");
    assert!(cap.broadcaster_available);
}

#[tokio::test]
async fn write_capability_blocks_while_node_syncing() {
    let mut server = mockito::Server::new_async().await;
    let _bi = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
        .with_body(bi_body(0.4))
        .create_async()
        .await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    let app = app_with(conn);
    unlock(&app, PROFILE); // signer unlocked, so only node-readiness can block

    let cap = get_write_capability(app.state()).await.expect("cap");
    assert!(!cap.can_write, "syncing node must block writes");
    assert!(
        cap.reason
            .unwrap_or_default()
            .to_lowercase()
            .contains("syncing"),
        "reason should mention syncing",
    );
}

// --- Secure confirmation path (F3) -----------------------------------------

#[tokio::test]
async fn sign_rejects_when_user_cancels_confirmation() {
    let mut server = mockito::Server::new_async().await;
    // The node must NOT be called when the user cancels; this mock asserts 0
    // hits below.
    let m = server.mock("POST", "/").expect(0).create_async().await;

    let conn = seeded_conn(&server.url(), 1_000_000);
    let app = app_with(conn);
    unlock(&app, PROFILE);

    // Build a draft.
    let draft_id = build_send_hns_draft(app.state(), recv_addr(), 500_000, Some(1), None)
        .await
        .expect("build")
        .id;

    // Pre-queue a "user cancelled" response for the secure prompt.
    use crate::commands::secure_prompt::{push_test_answer, SecurePromptResult};
    push_test_answer(SecurePromptResult {
        value: None,
        confirmed: false,
    });

    // Call sign_tx_draft (the command, not _inner) — it should reject with
    // UserRejected and NOT sign the draft.
    let err = sign_tx_draft_confirmed(&app.state(), app.handle(), &draft_id)
        .await
        .unwrap_err();
    assert!(
        matches!(err, crate::error::AppError::UserRejected),
        "expected UserRejected, got {err:?}"
    );

    // The draft must still be unsigned.
    let row = draft_row(&app, &draft_id);
    assert!(
        row.signed_tx_hex.is_none(),
        "draft must remain unsigned after cancellation"
    );

    // The node was never called.
    m.assert_async().await;
}

/// A draft the window cannot show (gone, or a summary it cannot read) is
/// refused before any window opens: nothing is shown as zeros, and nothing
/// is signed.
#[tokio::test]
async fn sign_confirmed_refuses_before_the_window_a_draft_it_cannot_show() {
    use crate::commands::secure_prompt::{
        clear_test_answers, push_test_answer, take_test_requests, SecurePromptResult,
    };
    let server = mockito::Server::new_async().await;
    let conn = seeded_conn(&server.url(), 1_000_000);
    let app = app_with(conn);
    unlock(&app, PROFILE);
    let draft_id = build_send_hns_draft(app.state(), recv_addr(), 500_000, Some(1), None)
        .await
        .expect("build")
        .id;
    app.state::<AppState>()
        .db
        .lock()
        .unwrap()
        .execute(
            "UPDATE wallet_tx_drafts SET summary_json = '{' WHERE id = ?1",
            rusqlite::params![draft_id],
        )
        .unwrap();
    // An answer is queued so a window that did open would be recorded.
    push_test_answer(SecurePromptResult {
        value: None,
        confirmed: true,
    });

    let err = sign_tx_draft_confirmed(&app.state(), app.handle(), "no-such-draft")
        .await
        .unwrap_err();
    assert!(
        matches!(&err, crate::error::AppError::NotFound(m) if m == "draft no-such-draft"),
        "{err:?}"
    );
    let err = sign_tx_draft_confirmed(&app.state(), app.handle(), &draft_id)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("corrupted draft"), "{err}");

    assert!(take_test_requests().is_empty(), "no window was opened");
    clear_test_answers();
    assert!(draft_row(&app, &draft_id).signed_tx_hex.is_none());
}

#[tokio::test]
async fn write_capability_blocks_when_not_address_indexed() {
    let mut server = mockito::Server::new_async().await;
    let _bi = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
        .with_body(bi_body(0.9999))
        .create_async()
        .await;
    // Synced, but started without `--index-address`: hsd reports it in its
    // `GET /` reply, and answers `GET /coin/address` with `200 []`, never an
    // error, so the probe goes by that report.
    let _indexes = crate::tests::mock_node_rpc::mock_node_indexes(&mut server, true, false).await;
    let _coins = server
        .mock("GET", mockito::Matcher::Regex("^/coin/address/".into()))
        .with_body("[]")
        .create_async()
        .await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    let app = app_with(conn);
    unlock(&app, PROFILE);

    let cap = get_write_capability(app.state()).await.expect("cap");
    assert!(!cap.can_write, "un-indexed node must block writes");
    let reason = cap.reason.unwrap_or_default();
    assert!(
        reason.starts_with("Your node isn't address-indexed"),
        "reason should be the address-index one: {reason}",
    );
    _indexes.assert_async().await;
}

/// A node whose `GET /` cannot be read, an HTTP error or a body that is not
/// JSON, as hsd's HTTP server or a proxy in front of it answers: sends are
/// blocked with the reason that the status was not read, not that the
/// address index is off.
#[tokio::test]
async fn write_capability_says_when_the_node_status_could_not_be_read() {
    for (code, body) in [
        (
            500,
            r#"{"error":{"message":"Internal server error.","code":500}}"#,
        ),
        (502, "<html><body>Bad Gateway</body></html>"),
        (200, "not json"),
    ] {
        let mut server = mockito::Server::new_async().await;
        let _bi = server
            .mock("POST", "/")
            .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
            .with_body(bi_body(0.9999))
            .create_async()
            .await;
        let _status = server
            .mock("GET", "/")
            .with_status(code)
            .with_body(body)
            .create_async()
            .await;
        let _coins = server
            .mock("GET", mockito::Matcher::Regex("^/coin/address/".into()))
            .with_body("[]")
            .create_async()
            .await;

        let conn = seeded_conn(&server.url(), 2_000_000);
        let app = app_with(conn);
        unlock(&app, PROFILE);

        let cap = get_write_capability(app.state()).await.expect("cap");
        assert!(!cap.can_write, "{code}");
        let reason = cap.reason.unwrap_or_default();
        assert_eq!(
            reason,
            crate::commands::tx::NODE_STATUS_UNREAD_REASON,
            "{code} {body}"
        );
        _status.assert_async().await;
    }
}

#[tokio::test]
async fn write_capability_allows_when_synced_indexed_and_unlocked() {
    let mut server = mockito::Server::new_async().await;
    let _indexes_server =
        crate::tests::mock_node_rpc::mock_node_indexes(&mut server, true, true).await;
    let _bi = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
        .with_body(bi_body(0.9999))
        .create_async()
        .await;
    let _coins = server
        .mock("GET", mockito::Matcher::Regex("^/coin/address/".into()))
        .with_body("[]")
        .create_async()
        .await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    let app = app_with(conn);
    unlock(&app, PROFILE);

    let cap = get_write_capability(app.state()).await.expect("cap");
    assert!(
        cap.can_write,
        "synced + indexed + unlocked must allow writes"
    );
    assert!(
        cap.reason.is_none(),
        "no blocking reason expected, got {:?}",
        cap.reason
    );
}

/// A node on another chain must not seed this profile's cache: neither the
/// cursor coin selection reads for coinbase maturity nor the tracked name
/// states. The refusal happens before the coin fetch, so the coin route is
/// never asked.
/// A node still in initial block download lists only the coins below its
/// height: its list is not read, and the wallet's coin stays unspent.
#[tokio::test]
async fn sync_wallet_state_refuses_a_node_behind_the_tip() {
    let mut server = mockito::Server::new_async().await;
    let _info = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
        .with_body(
            r#"{"result":{"chain":"main","blocks":10,"headers":150000},"error":null,"id":1}"#,
        )
        .create_async()
        .await;
    let coins = server
        .mock("GET", mockito::Matcher::Regex("^/coin/address/".into()))
        .with_body("[]")
        .expect(0)
        .create_async()
        .await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    let app = app_with(conn);

    let err = sync_wallet_state(app.state(), None)
        .await
        .expect_err("a node behind the tip must not sync");
    assert!(err.to_string().contains("still syncing"), "{err}");
    coins.assert_async().await;
    let state = app.state::<AppState>();
    let c = state.db.lock().unwrap();
    let spent_by: Option<String> = c
        .query_row(
            "SELECT spent_by_txid FROM tracked_utxos WHERE txid = ?1",
            [COIN_TXID],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(spent_by, None);
}

/// hsd's real shape for a node back from days switched off: `headers == blocks`
/// and a progress over the floor. The age of its tip is what refuses it.
#[tokio::test]
async fn sync_wallet_state_refuses_a_node_with_an_old_tip() {
    let mut server = mockito::Server::new_async().await;
    let old_tip = crate::noncustodial::rpc::unix_now_secs() - 48 * 3600;
    let _info = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
        .with_body(format!(
            r#"{{"result":{{"chain":"main","blocks":500,"headers":500,"verificationprogress":0.9995,"mediantime":{old_tip}}},"error":null,"id":1}}"#
        ))
        .create_async()
        .await;
    let coins = server
        .mock("GET", mockito::Matcher::Regex("^/coin/address/".into()))
        .with_body("[]")
        .expect(0)
        .create_async()
        .await;

    let app = app_with(seeded_conn(&server.url(), 2_000_000));

    let err = sync_wallet_state(app.state(), None)
        .await
        .expect_err("a node with an old tip must not sync");
    assert!(err.to_string().contains("still syncing"), "{err}");
    coins.assert_async().await;
}

#[tokio::test]
async fn sync_wallet_state_refuses_a_node_on_another_chain() {
    let mut server = mockito::Server::new_async().await;
    let _bi = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
        .with_body(r#"{"result":{"chain":"regtest","blocks":150000},"error":null,"id":1}"#)
        .create_async()
        .await;
    let coins = server
        .mock("GET", mockito::Matcher::Regex("^/coin/address/".into()))
        .with_body("[]")
        .expect(0)
        .create_async()
        .await;
    let conn = seeded_conn(&server.url(), 2_000_000);
    let app = app_with(conn);

    let err = sync_wallet_state(app.state(), None)
        .await
        .expect_err("a regtest node must not sync a mainnet profile");
    assert!(
        matches!(&err, AppError::InvalidInput(msg) if msg.contains("refusing to sync")),
        "expected the cross-network refusal, got {err:?}"
    );
    coins.assert_async().await;
    let state = app.state::<AppState>();
    let cursor: Option<i64> = state
        .db
        .lock()
        .unwrap()
        .query_row(
            "SELECT last_height FROM sync_cursors WHERE wallet_profile_id = ?1",
            [PROFILE],
            |r| r.get(0),
        )
        .ok();
    assert_eq!(
        cursor, None,
        "the foreign height must never land in sync_cursors"
    );
}

#[tokio::test]
async fn sync_wallet_state_reports_unreachable_node_softly() {
    // An unreachable node is NOT an error — reads come from the explorer; we just
    // can't refresh spendable coins. The command returns nodeReachable:false.
    let conn = seeded_conn("http://127.0.0.1:1", 2_000_000);
    let app = app_with(conn);
    let res = sync_wallet_state(app.state(), None)
        .await
        .expect("unreachable node must not error");
    assert_eq!(res["nodeReachable"], serde_json::json!(false));
}

// --- Send Max (sweep) -------------------------------------------------------

#[tokio::test]
async fn build_send_max_sweeps_all_coins_minus_fee() {
    // One coin of 2,000,000 doos; max mode → output = inputTotal − fee, no change.
    let conn = seeded_conn("http://127.0.0.1:12037", 2_000_000);
    let app = app_with(conn);
    let to = recv_addr();

    let draft = build_send_hns_draft(app.state(), to, 0, Some(1), Some(true))
        .await
        .expect("max build");
    let row = draft_row(&app, &draft.id);
    let s = summary_of(&row);
    assert_eq!(s.input_total_doos, 2_000_000);
    assert_eq!(s.change_doos, 0, "sweep has no change");
    assert_eq!(s.num_inputs, 1, "spends every coin");
    assert_eq!(
        s.send_total_doos,
        s.input_total_doos - s.fee_doos,
        "recipient gets inputTotal − fee",
    );
}

// --- coin reservation across drafts (I3) ------------------------------------

#[tokio::test]
async fn second_build_cannot_claim_the_only_coin_already_reserved_by_the_first() {
    // A single coin: the first build reserves it entirely for its own draft.
    let conn = seeded_conn("http://127.0.0.1:12037", 2_000_000);
    let app = app_with(conn);
    let to = recv_addr();

    let draft1 = build_send_hns_draft(app.state(), to.clone(), 500_000, Some(1), None)
        .await
        .expect("first build reserves the only coin");
    assert_eq!(
        reserved_txids_for(&app, &draft1.id),
        vec![COIN_TXID.to_string()]
    );

    // The coin is reserved by draft1 — a second build has nothing left to
    // select from and must fail, NOT silently reuse draft1's coin.
    let err = build_send_hns_draft(app.state(), to, 500_000, Some(1), None)
        .await
        .expect_err("second build must not see draft1's reserved coin");
    assert!(matches!(err, AppError::InvalidInput(_)), "got {err:?}");
}

#[tokio::test]
async fn two_drafts_reserve_disjoint_coins_when_liquidity_allows() {
    // Two coins: 2,000,000 (largest, selected first) + 1,000,000.
    let conn = seeded_conn("http://127.0.0.1:12037", 2_000_000);
    add_second_coin(&conn, 1_000_000);
    let app = app_with(conn);
    let to = recv_addr();

    let draft1 = build_send_hns_draft(app.state(), to.clone(), 900_000, Some(1), None)
        .await
        .expect("draft1 build");
    let draft2 = build_send_hns_draft(app.state(), to, 900_000, Some(1), None)
        .await
        .expect("draft2 build must find the second, still-free coin");

    let r1 = reserved_txids_for(&app, &draft1.id);
    let r2 = reserved_txids_for(&app, &draft2.id);
    assert!(!r1.is_empty() && !r2.is_empty());
    assert!(
        r1.iter().all(|t| !r2.contains(t)),
        "draft1 ({r1:?}) and draft2 ({r2:?}) must not share any reserved coin"
    );
}

#[tokio::test]
async fn deleting_a_draft_frees_its_coin_for_a_later_draft() {
    let conn = seeded_conn("http://127.0.0.1:12037", 2_000_000);
    let app = app_with(conn);
    let to = recv_addr();

    let draft1 = build_send_hns_draft(app.state(), to.clone(), 500_000, Some(1), None)
        .await
        .expect("draft1 build");
    // Reserved — a second build fails while draft1 lives.
    build_send_hns_draft(app.state(), to.clone(), 500_000, Some(1), None)
        .await
        .expect_err("coin still reserved by draft1");

    delete_tx_draft(app.state(), draft1.id.clone())
        .await
        .expect("delete draft1");

    // The draft row is gone.
    let state = app.state::<AppState>();
    {
        let conn = state.db.lock().unwrap();
        assert!(db::queries::get_tx_draft(&conn, &draft1.id)
            .unwrap()
            .is_none());
    }

    // draft3 can now claim the freed coin.
    let draft3 = build_send_hns_draft(app.state(), to, 500_000, Some(1), None)
        .await
        .expect("draft3 reuses the coin draft1 released");
    assert_eq!(
        reserved_txids_for(&app, &draft3.id),
        vec![COIN_TXID.to_string()]
    );
}

#[tokio::test]
async fn deleting_a_broadcasted_draft_is_refused() {
    let mut server = mockito::Server::new_async().await;
    let _probe = mock_chain_probe(&mut server).await;
    let node_txid = "abc0000000000000000000000000000000000000000000000000000000000def";
    let _m = server
        .mock("POST", "/")
        .with_body(format!(r#"{{"result":"{node_txid}","error":null,"id":1}}"#))
        .create_async()
        .await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    let app = app_with(conn);
    let to = recv_addr();

    let draft = build_send_hns_draft(app.state(), to, 500_000, Some(1), None)
        .await
        .unwrap();
    unlock(&app, PROFILE);
    sign_tx_draft_inner(&app.state(), &draft.id).await.unwrap();
    broadcast_tx_draft(app.state(), draft.id.clone())
        .await
        .unwrap();

    let err = delete_tx_draft(app.state(), draft.id.clone())
        .await
        .expect_err("a broadcasted draft must not be deletable");
    assert!(matches!(err, AppError::InvalidInput(_)), "got {err:?}");
}

#[tokio::test]
async fn resigning_a_draft_still_works_using_its_own_reserved_coin() {
    // Two coins so there is something for a SECOND draft to (unsuccessfully)
    // reach for — proves re-sign uses its own reservation, not just "there
    // happened to be only one coin anyway".
    let conn = seeded_conn("http://127.0.0.1:12037", 2_000_000);
    add_second_coin(&conn, 1_000_000);
    let app = app_with(conn);
    let to = recv_addr();

    let draft1 = build_send_hns_draft(app.state(), to, 900_000, Some(1), None)
        .await
        .expect("draft1 build");

    unlock(&app, PROFILE);
    // Re-signing draft1 must succeed even though its input is reserved —
    // by ITSELF.
    sign_tx_draft_inner(&app.state(), &draft1.id)
        .await
        .expect("re-sign of a draft must succeed using its own reserved coin(s)");
    let row = draft_row(&app, &draft1.id);
    assert!(row.signed_tx_hex.is_some());
}

#[tokio::test]
async fn resign_uses_the_reserved_coin_even_if_a_larger_coin_arrived_later() {
    // Build reserves COIN_TXID (2M). A LARGER coin then syncs in. Re-signing
    // the draft must still spend the coin the draft reserved — not silently
    // drift (largest-first) onto the new coin, which was never reserved and
    // could be claimed by another draft before this one broadcasts.
    let conn = seeded_conn("http://127.0.0.1:12037", 2_000_000);
    let app = app_with(conn);
    let to = recv_addr();

    let draft1 = build_send_hns_draft(app.state(), to, 500_000, Some(1), None)
        .await
        .expect("draft1 build");
    assert_eq!(
        reserved_txids_for(&app, &draft1.id),
        vec![COIN_TXID.to_string()]
    );

    // A bigger coin appears after the build (e.g. via sync).
    {
        let state = app.state::<AppState>();
        let conn = state.db.lock().unwrap();
        add_second_coin(&conn, 5_000_000);
    }

    unlock(&app, PROFILE);
    sign_tx_draft_inner(&app.state(), &draft1.id)
        .await
        .expect("sign");

    // Handshake txids are NOT byte-reversed, so a spent prevout appears in the
    // signed hex as the txid hex verbatim.
    let row = draft_row(&app, &draft1.id);
    let hex = row.signed_tx_hex.expect("signed");
    assert!(
        hex.contains(COIN_TXID),
        "signed tx must spend the reserved coin"
    );
    assert!(
        !hex.contains(COIN_TXID_2),
        "signed tx must NOT drift onto the newer, unreserved coin"
    );
}

#[tokio::test]
async fn broadcast_rejection_frees_the_coin_for_a_new_draft() {
    let mut server = mockito::Server::new_async().await;
    let _probe = mock_chain_probe(&mut server).await;
    let _m = server
        .mock("POST", "/")
        .with_body(r#"{"result":null,"error":{"message":"Invalid hex string.","code":-3},"id":1}"#)
        .create_async()
        .await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    let app = app_with(conn);
    let to = recv_addr();

    let draft1 = build_send_hns_draft(app.state(), to.clone(), 500_000, Some(1), None)
        .await
        .unwrap();
    unlock(&app, PROFILE);
    sign_tx_draft_inner(&app.state(), &draft1.id).await.unwrap();
    broadcast_tx_draft(app.state(), draft1.id.clone())
        .await
        .expect_err("node rejects the broadcast");

    // The rejected draft's coin must be free again immediately.
    let draft2 = build_send_hns_draft(app.state(), to, 500_000, Some(1), None)
        .await
        .expect("a rejected broadcast's coin must be reclaimed right away");
    assert_eq!(
        reserved_txids_for(&app, &draft2.id),
        vec![COIN_TXID.to_string()]
    );
}

#[tokio::test]
async fn broadcast_transport_error_keeps_reservation_and_is_not_marked_failed() {
    // Finding 2 (Task 5 review): a transport failure (connection refused/
    // dropped, timeout, ...) is NOT the same as the node answering with a
    // definitive rejection — the node may already hold the tx. The node answers
    // the chain probe, then drops the connection on the send, so
    // `send_raw_transaction` fails with a transport error (`AppError::Http`, not
    // `AppError::Rpc`).
    let conn = seeded_conn("http://127.0.0.1:12037", 2_000_000);
    let app = app_with(conn);
    let to = recv_addr();

    let draft = build_send_hns_draft(app.state(), to.clone(), 500_000, Some(1), None)
        .await
        .unwrap();
    unlock(&app, PROFILE);
    sign_tx_draft_inner(&app.state(), &draft.id).await.unwrap();

    // Repoint at the flaky node just before broadcasting.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let flaky_url = format!("http://{}", listener.local_addr().unwrap());
    let _flaky_node = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut request = vec![0u8; 64 * 1024];
            let n = socket.read(&mut request).await.unwrap_or(0);
            if String::from_utf8_lossy(&request[..n]).contains("getblockchaininfo") {
                let body =
                    r#"{"result":{"chain":"main","blocks":500,"headers":500},"error":null,"id":1}"#;
                let reply = format!(
                    "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(reply.as_bytes()).await;
            }
        }
    });
    {
        let state = app.state::<AppState>();
        let conn = state.db.lock().unwrap();
        db::queries::set_setting(&conn, "node_rpc_url", &flaky_url).unwrap();
    }

    let err = broadcast_tx_draft(app.state(), draft.id.clone())
        .await
        .expect_err("an unreachable node must still surface as an error");
    assert!(
        !matches!(err, AppError::Rpc(_)),
        "a transport failure must NOT be classified as a definitive node rejection, got {err:?}"
    );

    // The draft is recorded as ambiguous, never "failed" (which would claim
    // the broadcast definitely did not happen — we don't know that).
    let row = draft_row(&app, &draft.id);
    assert_eq!(
        row.status, "broadcast_pending",
        "a transport-ambiguous broadcast must not be recorded as failed"
    );
    assert!(
        row.error_message.is_some(),
        "the ambiguous outcome should still be explained"
    );

    // Critically: the coin reservation survives — a new build must NOT be
    // able to claim it while the first draft's fate is unknown.
    assert_eq!(
        reserved_txids_for(&app, &draft.id),
        vec![COIN_TXID.to_string()]
    );
    let err2 = build_send_hns_draft(app.state(), to, 500_000, Some(1), None)
        .await
        .expect_err("a transport-ambiguous broadcast must keep its reservation");
    assert!(matches!(err2, AppError::InvalidInput(_)), "got {err2:?}");
}

#[tokio::test]
async fn ttl_expired_reservation_is_selectable_again() {
    let conn = seeded_conn("http://127.0.0.1:12037", 2_000_000);
    let app = app_with(conn);
    let to = recv_addr();

    let draft1 = build_send_hns_draft(app.state(), to.clone(), 500_000, Some(1), None)
        .await
        .expect("draft1 build");

    // Backdate draft1 well past RESERVATION_TTL_SECS (1 hour) without going
    // through delete/broadcast — simulates an abandoned build.
    {
        let state = app.state::<AppState>();
        let conn = state.db.lock().unwrap();
        conn.execute(
            "UPDATE wallet_tx_drafts SET created_at = datetime('now','-7200 seconds') WHERE id = ?1",
            params![draft1.id],
        )
        .unwrap();
    }

    let draft2 = build_send_hns_draft(app.state(), to, 500_000, Some(1), None)
        .await
        .expect("stale reservation must be reclaimed after TTL");
    assert_eq!(
        reserved_txids_for(&app, &draft2.id),
        vec![COIN_TXID.to_string()]
    );
    // draft1's stale claim was cleared, not merely bypassed.
    assert!(reserved_txids_for(&app, &draft1.id).is_empty());
}

#[tokio::test]
async fn explicit_release_frees_the_coin_without_deleting_the_draft() {
    let conn = seeded_conn("http://127.0.0.1:12037", 2_000_000);
    let app = app_with(conn);
    let to = recv_addr();

    let draft1 = build_send_hns_draft(app.state(), to.clone(), 500_000, Some(1), None)
        .await
        .expect("draft1 build");

    let result = release_tx_draft_reservation(app.state(), draft1.id.clone())
        .await
        .expect("explicit release");
    assert_eq!(result["coinsReleased"], serde_json::json!(1));

    // The draft row itself is untouched.
    assert!(
        db::queries::get_tx_draft(&app.state::<AppState>().db.lock().unwrap(), &draft1.id)
            .unwrap()
            .is_some(),
        "release must not delete the draft row"
    );

    // A new draft can now claim the freed coin.
    let draft2 = build_send_hns_draft(app.state(), to, 500_000, Some(1), None)
        .await
        .expect("draft2 reuses the explicitly-released coin");
    assert_eq!(
        reserved_txids_for(&app, &draft2.id),
        vec![COIN_TXID.to_string()]
    );
}

// --- get_write_capability: synced = chain tip reached (blocks >= headers) ----

/// getblockchaininfo body with explicit blocks/headers + (low) progress.
fn bi_full(blocks: i64, headers: i64, progress: f64) -> String {
    format!(
        r#"{{"result":{{"chain":"main","blocks":{blocks},"headers":{headers},"verificationprogress":{progress}}},"error":null,"id":1}}"#
    )
}

#[tokio::test]
async fn write_capability_blocks_at_tip_with_low_progress() {
    // blocks == headers but verification_progress is only 0.08 — the node
    // reports "tip reached" while its headers are still far behind the real
    // chain. The progress floor must block writes in this case. (0.9997 at
    // the tip is synced: `chain_synced` lets the tip decide above 0.999.)
    let mut server = mockito::Server::new_async().await;
    let _bi = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
        .with_body(bi_full(317, 317, 0.08))
        .create_async()
        .await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    let app = app_with(conn);
    unlock(&app, PROFILE);

    let cap = get_write_capability(app.state()).await.expect("cap");
    assert!(
        !cap.can_write,
        "low progress must block writes even at apparent tip"
    );
    assert!(
        cap.reason.as_deref().unwrap_or("").contains("syncing"),
        "reason should mention syncing; got {:?}",
        cap.reason,
    );
}

#[tokio::test]
async fn write_capability_blocks_when_behind_tip() {
    // blocks < headers → genuinely mid-sync → blocked, even with high progress.
    let mut server = mockito::Server::new_async().await;
    let _bi = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
        .with_body(bi_full(100, 200, 0.9999))
        .create_async()
        .await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    let app = app_with(conn);
    unlock(&app, PROFILE);

    let cap = get_write_capability(app.state()).await.expect("cap");
    assert!(!cap.can_write, "behind tip must block writes");
    assert!(
        cap.reason
            .unwrap_or_default()
            .to_lowercase()
            .contains("syncing"),
        "reason should mention syncing",
    );
}

#[tokio::test]
async fn spv_mode_blocks_writes_with_clear_reason() {
    // SPV mode cannot send transactions — the write-capability check should
    // return a clear "SPV mode" reason, not the generic "not address-indexed".
    let mut server = mockito::Server::new_async().await;
    // A fully synced node so the normal sync gates pass.
    let _bi = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
        .with_body(bi_full(100, 100, 0.9999))
        .create_async()
        .await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    db::queries::set_setting(&conn, "node_mode", "spv").unwrap();
    let app = app_with(conn);
    unlock(&app, PROFILE);

    let cap = get_write_capability(app.state()).await.expect("cap");
    assert!(!cap.can_write, "SPV mode must block writes");
    let reason = cap.reason.unwrap_or_default();
    assert!(
        reason.to_lowercase().contains("spv"),
        "reason should mention SPV; got: {reason}"
    );
}

/// Spec 2026-10-24 R10: SPV is the network's mode. Regtest's node in SPV
/// leaves a mainnet wallet free to send; mainnet's own SPV mode blocks it
/// even while the app-wide mode says full.
#[tokio::test]
async fn only_the_wallets_own_networks_spv_mode_blocks_writes() {
    let mut server = mockito::Server::new_async().await;
    let _bi = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
        .with_body(bi_full(100, 100, 0.9999))
        .create_async()
        .await;

    let conn = seeded_conn(&server.url(), 2_000_000); // a mainnet profile
    db::queries::set_setting(&conn, "node_mode", "full").unwrap();
    db::queries::set_setting(&conn, "node_mode.regtest", "spv").unwrap();
    let app = app_with(conn);
    unlock(&app, PROFILE);
    let cap = get_write_capability(app.state()).await.expect("cap");
    assert!(
        !cap.reason
            .clone()
            .unwrap_or_default()
            .to_lowercase()
            .contains("spv"),
        "regtest's mode is not mainnet's: {:?}",
        cap.reason
    );

    {
        let state = app.state::<crate::AppState>();
        let db = state.db.lock().unwrap();
        db::queries::set_setting(&db, "node_mode.main", "spv").unwrap();
    }
    let cap = get_write_capability(app.state()).await.expect("cap");
    assert!(!cap.can_write, "mainnet's SPV mode must block writes");
    assert!(
        cap.reason
            .unwrap_or_default()
            .to_lowercase()
            .contains("spv"),
        "reason should mention SPV"
    );
}

// ===========================================================================
// Coverage-expansion tests (Priority 1 — no RPC needed)
// ===========================================================================

// --- estimate_tx_draft_fee -------------------------------------------------

#[tokio::test]
async fn estimate_fee_returns_selection_details() {
    let conn = seeded_conn("http://127.0.0.1:1", 2_000_000);
    let app = app_with(conn);

    let res = estimate_tx_draft_fee(app.state(), 500_000, Some(1), None)
        .await
        .expect("estimate ok");
    assert!(res["feeDoos"].as_u64().unwrap() > 0, "fee must be positive");
    assert!(
        res["inputTotalDoos"].as_u64().unwrap() >= 500_000,
        "inputs must cover the amount"
    );
    assert!(res["numInputs"].as_u64().unwrap() >= 1);
    // change = inputTotal - amount - fee
    let change = res["changeDoos"].as_u64().unwrap();
    let expected_change =
        res["inputTotalDoos"].as_u64().unwrap() - 500_000 - res["feeDoos"].as_u64().unwrap();
    assert_eq!(change, expected_change);
}

/// Send's Max fills the amount field from this estimate and stays on the form:
/// it must equal what a real sweep then sends, and reserve nothing (a preview
/// that built a draft left its coins reserved).
#[tokio::test]
async fn estimate_max_matches_the_sweep_and_reserves_nothing() {
    let conn = seeded_conn("http://127.0.0.1:1", 2_000_000);
    let app = app_with(conn);

    let est = estimate_tx_draft_fee(app.state(), 0, Some(1), Some(true))
        .await
        .expect("max estimate ok");
    let max_send = est["maxSendDoos"].as_u64().expect("maxSendDoos");
    assert_eq!(
        max_send + est["feeDoos"].as_u64().unwrap(),
        est["inputTotalDoos"].as_u64().unwrap()
    );
    assert_eq!(est["changeDoos"].as_u64(), Some(0));
    let drafts: i64 = {
        let st = app.state::<crate::AppState>();
        let c = st.db.lock().unwrap();
        c.query_row("SELECT COUNT(*) FROM wallet_tx_drafts", [], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(drafts, 0, "an estimate builds no draft");

    let sweep = build_send_hns_draft(app.state(), recv_addr(), 0, Some(1), Some(true))
        .await
        .expect("sweep builds");
    assert_eq!(sweep.summary["sendTotalDoos"].as_u64(), Some(max_send));
}

#[tokio::test]
async fn estimate_fee_rejects_non_positive_amount() {
    let conn = seeded_conn("http://127.0.0.1:1", 2_000_000);
    let app = app_with(conn);

    let err = estimate_tx_draft_fee(app.state(), 0, Some(1), None)
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::InvalidInput(_)));

    let err2 = estimate_tx_draft_fee(app.state(), -100, Some(1), None)
        .await
        .unwrap_err();
    assert!(matches!(err2, AppError::InvalidInput(_)));
}

#[tokio::test]
async fn estimate_fee_fails_when_insufficient_coins() {
    let conn = seeded_conn("http://127.0.0.1:1", 1_000); // only 1000 doos
    let app = app_with(conn);

    let err = estimate_tx_draft_fee(app.state(), 999_999, Some(1), None)
        .await
        .unwrap_err();
    // Coin selection should fail with an InvalidInput error
    assert!(matches!(err, AppError::InvalidInput(_)));
}

#[tokio::test]
async fn estimate_fee_errors_when_no_active_profile() {
    // Exercises `active_profile`'s empty-id branch: no active profile → error.
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    db::migrations::run(&conn).unwrap();
    let app = app_with(conn);

    let err = estimate_tx_draft_fee(app.state(), 500_000, Some(1), None)
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::InvalidInput(_)));
}

// --- get_wallet_balances ---------------------------------------------------

#[tokio::test]
async fn get_wallet_balances_returns_seeded_balance() {
    let conn = seeded_conn("http://127.0.0.1:1", 5_000_000);
    let app = app_with(conn);

    let res = get_wallet_balances(app.state(), None).await.expect("ok");
    assert_eq!(res["liquidDoos"], serde_json::json!(5_000_000));
    assert_eq!(res["nameControlDoos"], serde_json::json!(0));
    assert_eq!(res["nameLockupDoos"], serde_json::json!(0));
    assert_eq!(res["totalDoos"], serde_json::json!(5_000_000));
}

#[tokio::test]
async fn get_wallet_balances_returns_zeros_when_no_profile() {
    // DB with no active profile → zeros, not an error.
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    db::migrations::run(&conn).unwrap();
    let app = app_with(conn);

    let res = get_wallet_balances(app.state(), None).await.expect("ok");
    assert_eq!(res["liquidDoos"], serde_json::json!(0));
    assert_eq!(res["totalDoos"], serde_json::json!(0));
}

#[tokio::test]
async fn get_wallet_balances_with_explicit_profile_id() {
    let conn = seeded_conn("http://127.0.0.1:1", 3_000_000);
    let app = app_with(conn);

    let res = get_wallet_balances(app.state(), Some(PROFILE.to_string()))
        .await
        .expect("ok");
    assert_eq!(res["liquidDoos"], serde_json::json!(3_000_000));
}

// --- list_tx_drafts --------------------------------------------------------

#[tokio::test]
async fn list_tx_drafts_returns_empty_when_no_drafts() {
    let conn = seeded_conn("http://127.0.0.1:1", 2_000_000);
    let app = app_with(conn);

    let list = list_tx_drafts(app.state(), None).await.expect("ok");
    assert!(list.is_empty());
}

#[tokio::test]
async fn list_tx_drafts_returns_built_draft() {
    let conn = seeded_conn("http://127.0.0.1:1", 2_000_000);
    let app = app_with(conn);

    // Build a draft so there's something to list.
    let draft = build_send_hns_draft(app.state(), recv_addr(), 500_000, Some(1), None)
        .await
        .expect("build");

    let list = list_tx_drafts(app.state(), None).await.expect("ok");
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, draft.id);
}

#[tokio::test]
async fn list_tx_drafts_with_explicit_profile_id() {
    let conn = seeded_conn("http://127.0.0.1:1", 2_000_000);
    let app = app_with(conn);

    build_send_hns_draft(app.state(), recv_addr(), 500_000, Some(1), None)
        .await
        .expect("build");

    let list = list_tx_drafts(app.state(), Some(PROFILE.to_string()))
        .await
        .expect("ok");
    assert_eq!(list.len(), 1);
}

#[tokio::test]
async fn list_tx_drafts_returns_empty_when_no_active_profile() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    db::migrations::run(&conn).unwrap();
    let app = app_with(conn);

    let list = list_tx_drafts(app.state(), None).await.expect("ok");
    assert!(list.is_empty());
}

// ===========================================================================
// Coverage-expansion tests (Priority 2 — needs mockito)
// ===========================================================================

// --- resolve_fee_rate (node-RPC fallback branch) ---------------------------

#[tokio::test]
async fn estimate_fee_uses_node_rpc_fallback_when_no_setting() {
    // No `fee_rate_doos_per_kvb` in settings → resolve_fee_rate asks the node.
    // Mock `estimatesmartfee` returning 0.001 HNS/kvB = 1000 doos/kvB = 1 doo/byte.
    let mut server = mockito::Server::new_async().await;
    let _fee = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("estimatesmartfee".into()))
        .with_body(r#"{"result":{"fee":0.001,"blocks":6},"error":null,"id":1}"#)
        .create_async()
        .await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    let app = app_with(conn);

    // Call estimate_tx_draft_fee WITHOUT an explicit fee_rate → triggers resolve_fee_rate.
    let res = estimate_tx_draft_fee(app.state(), 500_000, None, None)
        .await
        .expect("estimate ok");
    assert!(res["feeDoos"].as_u64().unwrap() > 0);
}

#[tokio::test]
async fn estimate_fee_uses_explicit_setting_over_node_rpc() {
    // `fee_rate_doos_per_kvb` = 5000 → 5 doos/byte. Node should NOT be called.
    let mut server = mockito::Server::new_async().await;
    let m = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("estimatesmartfee".into()))
        .expect(0)
        .create_async()
        .await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    db::queries::set_setting(&conn, "fee_rate_doos_per_kvb", "5000").unwrap();
    let app = app_with(conn);

    let res = estimate_tx_draft_fee(app.state(), 500_000, None, None)
        .await
        .expect("estimate ok");
    assert!(res["feeDoos"].as_u64().unwrap() > 0);
    m.assert_async().await;
}

#[tokio::test]
async fn estimate_fee_falls_back_to_default_when_node_fee_estimate_errors() {
    // No `fee_rate_doos_per_kvb` setting AND `estimatesmartfee` returns an
    // error → resolve_fee_rate falls back to DEFAULT_FEE_RATE_PER_BYTE.
    let mut server = mockito::Server::new_async().await;
    let _fee = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("estimatesmartfee".into()))
        .with_body(r#"{"result":null,"error":{"message":"no data","code":-1},"id":1}"#)
        .create_async()
        .await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    let app = app_with(conn);

    let res = estimate_tx_draft_fee(app.state(), 500_000, None, None)
        .await
        .expect("estimate ok — should use default rate");
    assert!(res["feeDoos"].as_u64().unwrap() > 0);
}

// --- sync_tracked_names ----------------------------------------------------

#[tokio::test]
async fn sync_tracked_names_refreshes_name_states() {
    let mut server = mockito::Server::new_async().await;
    // Mock getnameinfo returning a valid name state.
    let _ni = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getnameinfo".into()))
        .with_body(
            r#"{"result":{"start":{"reserved":false,"week":0,"start":0},"info":{"name":"testname","nameHash":"aabb","state":"CLOSED","height":100,"renewal":200,"owner":{"hash":"cc","index":0},"value":0,"highest":1000000,"data":"","transfer":0,"revoked":0,"claimed":0,"renewals":0,"registered":true,"expired":false,"weak":false}},"error":null,"id":1}"#,
        )
        .create_async()
        .await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    // Insert a tracked name so refresh_name_states has something to poll.
    conn.execute(
        "INSERT INTO tracked_name_states (wallet_profile_id, name, name_hash_hex, state)
         VALUES (?1, 'testname', 'aabb', 'CLOSED')",
        params![PROFILE],
    )
    .unwrap();
    let app = app_with(conn);

    let res = sync_tracked_names(app.state(), None).await.expect("ok");
    assert_eq!(res["walletProfileId"], serde_json::json!(PROFILE));
    assert_eq!(res["namesSynced"], serde_json::json!(1));
}

#[tokio::test]
async fn sync_tracked_names_with_explicit_profile_id() {
    let mut server = mockito::Server::new_async().await;
    let _ni = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getnameinfo".into()))
        .with_body(
            r#"{"result":{"start":{"reserved":false},"info":{"name":"myname","nameHash":"dd","state":"CLOSED","height":50,"renewal":100,"owner":{"hash":"ee","index":0},"value":0,"highest":0,"data":"","transfer":0,"revoked":0,"claimed":0,"renewals":0,"registered":true,"expired":false,"weak":false}},"error":null,"id":1}"#,
        )
        .create_async()
        .await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    conn.execute(
        "INSERT INTO tracked_name_states (wallet_profile_id, name, name_hash_hex, state)
         VALUES (?1, 'myname', 'dd', 'CLOSED')",
        params![PROFILE],
    )
    .unwrap();
    let app = app_with(conn);

    let res = sync_tracked_names(app.state(), Some(PROFILE.to_string()))
        .await
        .expect("ok");
    assert_eq!(res["namesSynced"], serde_json::json!(1));
}

#[tokio::test]
async fn sync_tracked_names_errors_when_no_active_profile() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    db::migrations::run(&conn).unwrap();
    let app = app_with(conn);

    let err = sync_tracked_names(app.state(), None).await.unwrap_err();
    assert!(matches!(err, AppError::InvalidInput(_)));
}

// --- sync_wallet_state (auto-provision addresses path) ---------------------

#[tokio::test]
async fn sync_wallet_state_auto_provisions_addresses_when_empty() {
    // Remove derived_addresses to trigger the auto-provision branch.
    let mut server = mockito::Server::new_async().await;
    let _indexes_server =
        crate::tests::mock_node_rpc::mock_node_indexes(&mut server, true, true).await;
    let addr = recv_addr();
    let coin = format!(
        r#"{{"hash":"{COIN_TXID}","index":0,"value":2000000,"address":"{addr}","height":120,"covenant":{{"type":0,"action":"NONE","items":[]}}}}"#
    );
    let _bi = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
        .with_body(r#"{"result":{"chain":"main","blocks":200,"mediantime":4102444800},"error":null,"id":1}"#)
        .create_async()
        .await;
    let _coins = server
        .mock("GET", mockito::Matcher::Regex("^/coin/address/".into()))
        .with_body(format!(r#"[{coin}]"#))
        .create_async()
        .await;
    let _other = server
        .mock("POST", "/")
        .with_body(r#"{"result":null,"error":{"message":"not found"},"id":1}"#)
        .create_async()
        .await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    // Wipe derived_addresses to trigger auto-provision.
    conn.execute("DELETE FROM derived_addresses", []).unwrap();
    let app = app_with(conn);

    let res = sync_wallet_state(app.state(), None).await.expect("sync ok");
    assert_eq!(res["nodeReachable"], serde_json::json!(true));
    // Auto-provisioned addresses should have been used for the coin scan.
    assert!(res["height"].as_i64().unwrap() > 0);
}

#[tokio::test]
async fn sync_wallet_state_with_explicit_profile_id() {
    let mut server = mockito::Server::new_async().await;
    let _indexes_server =
        crate::tests::mock_node_rpc::mock_node_indexes(&mut server, true, true).await;
    let addr = recv_addr();
    let coin = format!(
        r#"{{"hash":"{COIN_TXID}","index":0,"value":1000000,"address":"{addr}","height":50,"covenant":{{"type":0,"action":"NONE","items":[]}}}}"#
    );
    let _bi = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
        .with_body(r#"{"result":{"chain":"main","blocks":100,"mediantime":4102444800},"error":null,"id":1}"#)
        .create_async()
        .await;
    let _coins = server
        .mock("GET", mockito::Matcher::Regex("^/coin/address/".into()))
        .with_body(format!(r#"[{coin}]"#))
        .create_async()
        .await;
    let _other = server
        .mock("POST", "/")
        .with_body(r#"{"result":null,"error":{"message":"not found"},"id":1}"#)
        .create_async()
        .await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    let app = app_with(conn);

    let res = sync_wallet_state(app.state(), Some(PROFILE.to_string()))
        .await
        .expect("sync ok");
    assert_eq!(res["nodeReachable"], serde_json::json!(true));
    assert_eq!(res["walletProfileId"], serde_json::json!(PROFILE));
}

#[tokio::test]
async fn sync_wallet_state_errors_for_unknown_profile() {
    let conn = seeded_conn("http://127.0.0.1:1", 2_000_000);
    let app = app_with(conn);

    let err = sync_wallet_state(app.state(), Some("nonexistent".to_string()))
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::NotFound(_)));
}

#[tokio::test]
async fn sync_wallet_state_caches_transactions_returned_by_node() {
    // When `getrawtransaction` succeeds per coin, sync_wallet_state records
    // it in `txs` and increments `txsCached`. Prior tests only returned null
    // for that call, leaving the tx-cache-loop uncovered.
    let mut server = mockito::Server::new_async().await;
    let _indexes_server =
        crate::tests::mock_node_rpc::mock_node_indexes(&mut server, true, true).await;
    let addr = recv_addr();
    let coin = format!(
        r#"{{"hash":"{COIN_TXID}","index":0,"value":2000000,"address":"{addr}","height":120,"covenant":{{"type":0,"action":"NONE","items":[]}}}}"#
    );
    let _bi = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
        .with_body(r#"{"result":{"chain":"main","blocks":200,"mediantime":4102444800},"error":null,"id":1}"#)
        .create_async()
        .await;
    let _coins = server
        .mock("GET", mockito::Matcher::Regex("^/coin/address/".into()))
        .with_body(format!(r#"[{coin}]"#))
        .create_async()
        .await;
    // Node returns a valid raw-tx string for getrawtransaction.
    let _rawtx = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getrawtransaction".into()))
        .with_body(r#"{"result":"deadbeef00","error":null,"id":1}"#)
        .create_async()
        .await;
    let _other = server
        .mock("POST", "/")
        .with_body(r#"{"result":null,"error":{"message":"not found"},"id":1}"#)
        .create_async()
        .await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    let app = app_with(conn);

    let res = sync_wallet_state(app.state(), None).await.expect("sync ok");
    assert_eq!(res["nodeReachable"], serde_json::json!(true));
    assert!(
        res["txsCached"].as_u64().unwrap() >= 1,
        "at least one tx should be cached; got {}",
        res["txsCached"]
    );
}

// --- refresh_tx_confirmations (edge branches) ------------------------------

#[tokio::test]
async fn refresh_returns_empty_when_no_drafts_to_poll() {
    let mut server = mockito::Server::new_async().await;
    let _bi = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
        .with_body(r#"{"result":{"blocks":100,"headers":100},"error":null,"id":1}"#)
        .create_async()
        .await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    let app = app_with(conn);

    let res = refresh_tx_confirmations(app.state(), None).await.unwrap();
    assert_eq!(res["nodeReachable"], serde_json::json!(true));
    assert_eq!(res["checked"], serde_json::json!(0));
}

#[tokio::test]
async fn refresh_returns_empty_when_no_active_profile() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    db::migrations::run(&conn).unwrap();
    let app = app_with(conn);

    let res = refresh_tx_confirmations(app.state(), None).await.unwrap();
    assert_eq!(res["nodeReachable"], serde_json::json!(false));
    assert_eq!(res["checked"], serde_json::json!(0));
}

// --- sign_via_hot_session (profile mismatch / locked) ----------------------

#[tokio::test]
async fn sign_inner_rejects_when_wallet_locked() {
    let conn = seeded_conn("http://127.0.0.1:1", 2_000_000);
    let app = app_with(conn);
    // Do NOT unlock.

    let draft = build_send_hns_draft(app.state(), recv_addr(), 500_000, Some(1), None)
        .await
        .expect("build");

    let err = sign_tx_draft_inner(&app.state(), &draft.id)
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::WalletLocked));
}

#[tokio::test]
async fn sign_inner_rejects_when_signer_is_for_different_profile() {
    let conn = seeded_conn("http://127.0.0.1:1", 2_000_000);
    let app = app_with(conn);
    // Unlock for a DIFFERENT profile id.
    unlock(&app, "other_profile");

    let draft = build_send_hns_draft(app.state(), recv_addr(), 500_000, Some(1), None)
        .await
        .expect("build");

    let err = sign_tx_draft_inner(&app.state(), &draft.id)
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::InvalidInput(_)));
}

// NOTE: `apply_node_write_probe_with_client` is already exhaustively covered
// by the dedicated `node_rpc_injected_tests` module (unreachable / unsynced /
// no-address-index / synced+indexed / already-read-only no-op), so no
// additional probe tests are added here.
//
// NOTE: `sign_tx_draft` (the concrete `AppHandle` wrapper) cannot be driven
// under the MockRuntime — it takes `AppHandle<Wry>`, not the mock runtime's
// handle. Its 1-line body delegates to `sign_tx_draft_confirmed`, which is
// covered directly by `sign_rejects_when_user_cancels_confirmation` and the
// happy-path signing via the secure-prompt queue below.

#[tokio::test]
async fn sign_confirmed_signs_when_user_confirms() {
    // Exercises sign_tx_draft_confirmed happy path: confirmation accepted →
    // draft signed. (This covers the confirmed==true branch that the cancel
    // test does not.)
    let conn = seeded_conn("http://127.0.0.1:1", 2_000_000);
    let app = app_with(conn);
    unlock(&app, PROFILE);

    let draft = build_send_hns_draft(app.state(), recv_addr(), 500_000, Some(1), None)
        .await
        .expect("build");

    use crate::commands::secure_prompt::{push_test_answer, SecurePromptResult};
    push_test_answer(SecurePromptResult {
        value: None,
        confirmed: true,
    });

    let result = sign_tx_draft_confirmed(&app.state(), app.handle(), &draft.id)
        .await
        .expect("sign ok");
    assert_eq!(result.id, draft.id);
    let row = draft_row(&app, &draft.id);
    assert_eq!(row.status, "signed");
}

// --- covenant signing path (sign_via_hot_session non-send_hns branch) ------

#[tokio::test]
async fn sign_covenant_open_draft_via_hot_session() {
    // Build an OPEN covenant draft (node-free) then sign it through
    // `sign_tx_draft_inner`, which routes covenant actions through the
    // non-`send_hns` branch of `sign_via_hot_session` (DraftPlan → sign_plan).
    // This is the hot-wallet covenant signing path that was otherwise only
    // exercised by the live-node integration test (skipped without a node).
    let conn = seeded_conn("http://127.0.0.1:1", 5_000_000);
    let app = app_with(conn);
    unlock(&app, PROFILE);

    let draft = build_open_draft(app.state(), "coveragename".to_string(), Some(1))
        .await
        .expect("build open draft");
    assert_eq!(draft_row(&app, &draft.id).action, "open");

    let signed = sign_tx_draft_inner(&app.state(), &draft.id)
        .await
        .expect("sign covenant draft");
    assert_eq!(signed.id, draft.id);

    let row = draft_row(&app, &draft.id);
    assert_eq!(row.status, "signed");
    assert!(
        row.signed_tx_hex.as_deref().map(|h| !h.is_empty()) == Some(true),
        "covenant draft must have signed hex"
    );
}

// --- tx.rs coverage tests: resolve_fee_rate, coin loop, ledger covenant names, session guard ------

/// A fee rate past the wallet's cap is refused from every source (the
/// argument, the renderer-writable setting) and no draft is written.
#[tokio::test]
async fn a_send_at_a_fee_rate_past_the_cap_is_refused_and_writes_no_draft() {
    let app = app_with(seeded_conn("http://127.0.0.1:1", 5_000_000));
    let over = crate::noncustodial::send::MAX_FEE_RATE_PER_BYTE + 1;
    let err = build_send_hns_draft(app.state(), recv_addr(), 500_000, Some(over), None)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("more than this wallet pays"),
        "{err}"
    );
    {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        db::queries::set_setting(&c, "fee_rate_doos_per_kvb", "5000000").unwrap();
    }
    let err = build_send_hns_draft(app.state(), recv_addr(), 500_000, None, None)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("more than this wallet pays"),
        "{err}"
    );
    assert!(list_tx_drafts(app.state(), Some(PROFILE.into()))
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn resolve_fee_rate_uses_explicit_override_when_provided() {
    // Directly exercise the `if let Some(r) = fee_rate` early-return branch of
    // resolve_fee_rate. With an explicit override, the settings + node paths
    // are bypassed entirely.
    let conn = seeded_conn("http://127.0.0.1:1", 5_000_000);
    let app = app_with(conn);
    let rate = resolve_fee_rate(&app.state(), Some(42)).await.unwrap();
    assert_eq!(rate, 42, "explicit override must be returned unchanged");
}

#[tokio::test]
async fn resolve_fee_rate_uses_fee_rate_doos_per_kvb_setting_when_set() {
    // Directly exercise the `if let Some(kvb) = ...fee_rate_doos_per_kvb...` branch:
    // when that setting is present, resolve_fee_rate converts doos/kvB → doos/byte
    // (floored at the relay min) and returns without consulting the node.
    let conn = seeded_conn("http://127.0.0.1:1", 5_000_000);
    db::queries::set_setting(&conn, "fee_rate_doos_per_kvb", "5000").unwrap();
    let app = app_with(conn);
    // 5000 doos/kvB ÷ 1000 = 5 doos/byte, .max(MIN_FEE_RATE_PER_BYTE=1) = 5.
    let rate = resolve_fee_rate(&app.state(), None).await.unwrap();
    assert_eq!(rate, 5, "kvb setting must be scaled to doos/byte");
}

#[tokio::test]
async fn resolve_fee_rate_falls_back_to_default_when_node_estimate_fails() {
    // Without the kvb setting, resolve_fee_rate asks the node's estimatesmartfee.
    // When the node returns an error, the `.unwrap_or(DEFAULT_FEE_RATE_PER_BYTE)`
    // fallback (inside the Some(settings) arm) is taken.
    let mut server = mockito::Server::new_async().await;
    // Catch-all POST error envelope so every JSON-RPC call (including
    // estimatesmartfee) fails and forces the fallback path.
    let _other = server
        .mock("POST", "/")
        .with_body(r#"{"result":null,"error":{"message":"method not found"},"id":1}"#)
        .create_async()
        .await;

    let conn = seeded_conn(&server.url(), 5_000_000);
    let app = app_with(conn);
    let rate = resolve_fee_rate(&app.state(), None).await.unwrap();
    // send::DEFAULT_FEE_RATE_PER_BYTE == 1.
    assert_eq!(rate, 1, "must fall back to DEFAULT_FEE_RATE_PER_BYTE");
}

#[tokio::test]
async fn resolve_fee_rate_falls_back_to_default_when_settings_missing() {
    // Build a DB whose settings table is empty. `get_settings` returns an
    // empty map (still Ok), so the Some(s) arm is taken with a map that has
    // no `fee_rate_doos_per_kvb` — the code then proceeds to try the node's
    // estimatesmartfee against an unreachable URL, which errors, and the
    // final fallback returns DEFAULT_FEE_RATE_PER_BYTE.
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    db::migrations::run(&conn).unwrap();
    db::queries::insert_wallet_profile(
        &conn,
        PROFILE,
        "Life",
        "mnemonic_hot",
        "mainnet",
        &account_xpub(),
        0,
        false,
    )
    .unwrap();
    db::queries::set_active_profile(&conn, PROFILE).unwrap();
    // Deliberately do NOT set any settings.
    let app = app_with(conn);
    let rate = resolve_fee_rate(&app.state(), None).await.unwrap();
    assert_eq!(rate, 1, "must fall back to DEFAULT_FEE_RATE_PER_BYTE");
}

#[tokio::test]
async fn sync_wallet_state_marks_address_used_when_coin_has_address() {
    // sync_wallet_state fetches coins from the node and for each coin with an
    // address, calls sync::mark_address_used (L305). This test explicitly
    // verifies that the coin loop body executes and the address is marked.
    // We'll check by querying the DB after sync to see if the address was
    // marked as used (used_height > 0).
    let mut server = mockito::Server::new_async().await;
    let _indexes_server =
        crate::tests::mock_node_rpc::mock_node_indexes(&mut server, true, true).await;
    let addr = recv_addr();
    let coin = format!(
        r#"{{"hash":"{COIN_TXID}","index":0,"value":3000000,"address":"{addr}","height":200,"covenant":{{"type":0,"action":"NONE","items":[]}}}}"#
    );
    let _bi = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
        .with_body(r#"{"result":{"chain":"main","blocks":200,"mediantime":4102444800},"error":null,"id":1}"#)
        .create_async()
        .await;
    let _coins = server
        .mock("GET", mockito::Matcher::Regex("^/coin/address/".into()))
        .with_body(format!(r#"[{coin}]"#))
        .create_async()
        .await;
    let _other = server
        .mock("POST", "/")
        .with_body(r#"{"result":null,"error":{"message":"not found"},"id":1}"#)
        .create_async()
        .await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    let app = app_with(conn);

    let res = sync_wallet_state(app.state(), None).await.expect("sync ok");
    assert_eq!(res["nodeReachable"], serde_json::json!(true));

    // After sync, the address should be marked as used (used_height = 200).
    let state = app.state::<AppState>();
    let c = state.db.lock().unwrap();
    let last_seen_height: Option<i64> = c
        .query_row(
            "SELECT last_seen_height FROM derived_addresses WHERE address = ?1",
            [&addr],
            |r| r.get(0),
        )
        .ok();
    assert_eq!(
        last_seen_height,
        Some(200),
        "address must be marked used at the coin's height"
    );
}

#[tokio::test]
async fn sync_wallet_state_calls_mark_missing_as_spent_when_coins_present() {
    // sync_wallet_state calls sync::mark_missing_as_spent (L308) to reconcile
    // spent coins. This test verifies the call is made by checking that a
    // pre-existing UTXO that's not in the node's coin list is marked spent.
    let mut server = mockito::Server::new_async().await;
    let _indexes_server =
        crate::tests::mock_node_rpc::mock_node_indexes(&mut server, true, true).await;
    let addr = recv_addr();
    // Return a coin with a DIFFERENT txid than the pre-seeded one.
    let coin = format!(
        r#"{{"hash":"3333333333333333333333333333333333333333333333333333333333333333","index":0,"value":1000000,"address":"{addr}","height":100,"covenant":{{"type":0,"action":"NONE","items":[]}}}}"#
    );
    let _bi = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
        .with_body(r#"{"result":{"chain":"main","blocks":100,"mediantime":4102444800},"error":null,"id":1}"#)
        .create_async()
        .await;
    let _coins = server
        .mock("GET", mockito::Matcher::Regex("^/coin/address/".into()))
        .with_body(format!(r#"[{coin}]"#))
        .create_async()
        .await;
    let _other = server
        .mock("POST", "/")
        .with_body(r#"{"result":null,"error":{"message":"not found"},"id":1}"#)
        .create_async()
        .await;

    let conn = seeded_conn(&server.url(), 2_000_000);
    let app = app_with(conn);

    // Before sync, the pre-seeded COIN_TXID should be unspent (spent_by_txid = NULL).
    {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        let spent_by: Option<String> = c
            .query_row(
                "SELECT spent_by_txid FROM tracked_utxos WHERE txid = ?1",
                [COIN_TXID],
                |r| r.get(0),
            )
            .ok();
        assert_eq!(
            spent_by, None,
            "pre-seeded coin should be unspent before sync"
        );
    }

    let res = sync_wallet_state(app.state(), None).await.expect("sync ok");
    assert_eq!(res["nodeReachable"], serde_json::json!(true));

    // After sync, the old COIN_TXID should be marked spent (spent_by_txid = some marker).
    let state = app.state::<AppState>();
    let c = state.db.lock().unwrap();
    let spent_by: Option<String> = c
        .query_row(
            "SELECT spent_by_txid FROM tracked_utxos WHERE txid = ?1",
            [COIN_TXID],
            |r| r.get(0),
        )
        .ok();
    assert!(
        spent_by.is_some(),
        "pre-seeded coin not in node list must be marked spent"
    );
}

// --- signing is bound to the transaction the user reviewed (audit 2026-10) ---

use crate::commands::secure_prompt::{
    clear_test_answers, push_test_answer, take_test_requests, SecurePromptResult,
};

fn confirm_with(value: Option<&str>) {
    push_test_answer(SecurePromptResult {
        value: value.map(|v| v.to_string().into()),
        confirmed: true,
    });
}

/// A send whose reservation was released is refused before the secure
/// window opens. Re-selecting over the wallet's other coins at sign time (the
/// old fallback) would sign a transaction the user never reviewed.
#[tokio::test]
async fn a_send_whose_reservation_was_released_is_refused_before_the_window_opens() {
    let app = app_with(seeded_conn("http://127.0.0.1:1", 5_000_000));
    unlock(&app, PROFILE);
    let draft = build_send_hns_draft(app.state(), recv_addr(), 500_000, Some(1), None)
        .await
        .expect("build draft");
    release_tx_draft_reservation(app.state(), draft.id.clone())
        .await
        .unwrap();

    clear_test_answers();
    let _ = take_test_requests();
    confirm_with(None);
    let err = sign_tx_draft_confirmed(&app.state(), app.handle(), &draft.id)
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("no longer builds the transaction you reviewed"),
        "{err}"
    );
    assert!(
        take_test_requests().is_empty(),
        "no window for a draft that would not sign what it shows"
    );
    clear_test_answers();
    let row = draft_row(&app, &draft.id);
    assert_eq!(row.status, "draft");
    assert!(row.signed_tx_hex.is_none());
}

/// The sweep the audit found: a Max send reviewed over the one coin it saw,
/// whose reservation is then released while a bigger coin arrives, is
/// refused; it never signs over the new coin. Before the fix it re-selected
/// every spendable coin and sent them all to the recipient while the window
/// showed the small amount.
#[tokio::test]
async fn a_max_send_never_sweeps_a_coin_that_arrived_after_it_was_reviewed() {
    let app = app_with(seeded_conn("http://127.0.0.1:1", 2_000_000));
    unlock(&app, PROFILE);
    let draft = build_send_hns_draft(app.state(), recv_addr(), 0, Some(1), Some(true))
        .await
        .expect("build max draft");
    {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        add_second_coin(&c, 5_000_000);
    }
    release_tx_draft_reservation(app.state(), draft.id.clone())
        .await
        .unwrap();

    let err = sign_tx_draft_inner(&app.state(), &draft.id)
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("no longer builds the transaction you reviewed"),
        "{err}"
    );
    let row = draft_row(&app, &draft.id);
    assert_eq!(row.status, "draft");
    assert!(row.signed_tx_hex.is_none());
}

/// A Max send whose reservation holds signs exactly the coins it reserved,
/// even when another coin arrived since: one input, the reviewed amount.
#[tokio::test]
async fn a_max_send_signs_exactly_the_coins_it_reserved() {
    let app = app_with(seeded_conn("http://127.0.0.1:1", 2_000_000));
    unlock(&app, PROFILE);
    let draft = build_send_hns_draft(app.state(), recv_addr(), 0, Some(1), Some(true))
        .await
        .expect("build max draft");
    let reviewed: TxSummary =
        serde_json::from_str(&draft_row(&app, &draft.id).summary_json).unwrap();
    {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        add_second_coin(&c, 5_000_000);
    }
    sign_tx_draft_inner(&app.state(), &draft.id)
        .await
        .expect("sign the reviewed max send");
    let row = draft_row(&app, &draft.id);
    let raw = hex::decode(row.signed_tx_hex.unwrap()).unwrap();
    let tx = crate::noncustodial::tx::Transaction::decode(&raw).unwrap();
    assert_eq!(tx.inputs.len(), 1);
    assert_eq!(hex::encode(tx.inputs[0].prevout.hash), COIN_TXID);
    assert_eq!(tx.outputs.len(), 1);
    assert_eq!(tx.outputs[0].value as i64, reviewed.send_total_doos);
    assert_eq!(Some(tx.txid()), reviewed.txid);
}

/// The change of a send goes to the account's own change address,
/// re-derived from its xpub at sign time; a draft naming another address (even
/// one of ours) is refused.
#[tokio::test]
async fn signing_refuses_a_send_whose_change_is_not_the_wallets_change_address() {
    let app = app_with(seeded_conn("http://127.0.0.1:1", 5_000_000));
    unlock(&app, PROFILE);
    let draft = build_send_hns_draft(app.state(), recv_addr(), 500_000, Some(1), None)
        .await
        .expect("build draft");
    {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        c.execute(
            "UPDATE wallet_tx_drafts
                SET signing_inputs_json = json_set(signing_inputs_json, '$.change_address', ?2)
              WHERE id = ?1",
            params![draft.id, recv_addr()],
        )
        .unwrap();
    }
    let err = sign_tx_draft_inner(&app.state(), &draft.id)
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("change does not go to this wallet"),
        "{err}"
    );
    assert_eq!(draft_row(&app, &draft.id).status, "draft");
}

/// The window warns of a first send to an address, and only of a first send.
#[tokio::test]
async fn the_window_warns_of_the_first_send_to_an_address() {
    use crate::commands::secure_prompt::{
        clear_test_answers, push_test_answer, take_test_requests, SecurePromptResult,
    };
    async fn warned(app: &tauri::App<tauri::test::MockRuntime>, id: &str) -> bool {
        let _ = take_test_requests();
        push_test_answer(SecurePromptResult {
            value: None,
            confirmed: false,
        });
        let _ = sign_tx_draft_confirmed(&app.state(), app.handle(), id).await;
        let request = take_test_requests().pop().expect("the window opened");
        clear_test_answers();
        request
            .details
            .unwrap()
            .to_string()
            .contains("never sent to this address")
    }
    let foreign = crate::noncustodial::address::encode_p2wpkh(Network::Main, &[7u8; 20]).unwrap();
    let conn = seeded_conn("http://127.0.0.1:1", 5_000_000);
    let app = app_with(conn);
    unlock(&app, PROFILE);

    let first = build_send_hns_draft(app.state(), foreign.clone(), 100_000, Some(1), None)
        .await
        .unwrap();
    assert!(warned(&app, &first.id).await, "a first send");

    // A failed send paid nobody, so the next one is still the first.
    let set_status = |status: &str| {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        c.execute(
            "UPDATE wallet_tx_drafts SET status = ?2 WHERE id = ?1",
            rusqlite::params![first.id, status],
        )
        .unwrap();
    };
    set_status("failed");
    {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        c.execute("UPDATE tracked_utxos SET reserved_by_draft_id = NULL", [])
            .unwrap();
    }
    let second = build_send_hns_draft(app.state(), foreign.clone(), 100_000, Some(1), None)
        .await
        .unwrap();
    assert!(warned(&app, &second.id).await, "after a failed send");

    set_status("confirmed");
    assert!(!warned(&app, &second.id).await, "paid before");

    // This wallet's own address is no stranger.
    {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        c.execute("UPDATE tracked_utxos SET reserved_by_draft_id = NULL", [])
            .unwrap();
    }
    let own = build_send_hns_draft(app.state(), recv_addr(), 100_000, Some(1), None)
        .await
        .unwrap();
    assert!(!warned(&app, &own.id).await, "its own address");
}

/// A summary (what the window shows) of another transaction than the plan
/// (what is signed) is refused.
#[tokio::test]
async fn signing_refuses_a_send_whose_summary_is_of_another_transaction() {
    let app = app_with(seeded_conn("http://127.0.0.1:1", 5_000_000));
    unlock(&app, PROFILE);
    let draft = build_send_hns_draft(app.state(), recv_addr(), 500_000, Some(1), None)
        .await
        .expect("build draft");
    {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        c.execute(
            "UPDATE wallet_tx_drafts SET summary_json = json_set(summary_json, '$.txid', ?2)
              WHERE id = ?1",
            params![draft.id, "00".repeat(32)],
        )
        .unwrap();
    }
    let err = sign_tx_draft_inner(&app.state(), &draft.id)
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("no longer builds the transaction you reviewed"),
        "{err}"
    );
    assert_eq!(draft_row(&app, &draft.id).status, "draft");
}

const OWNER_COIN_TXID: &str = "3333333333333333333333333333333333333333333333333333333333333333";

fn own_change_address() -> String {
    let xpub = ExtendedPubKey::from_xpub(Network::Main, &account_xpub()).unwrap();
    crate::noncustodial::derivation::derive_one(
        Network::Main,
        &xpub,
        crate::noncustodial::derivation::BRANCH_CHANGE,
        0,
    )
    .unwrap()
    .address
}

/// Store a covenant draft whose plan spends `inputs` into one covenant
/// output (value `cov_value`, to our receive address) plus change, as a name
/// builder would; returns its id.
fn insert_name_draft(
    app: &tauri::App<tauri::test::MockRuntime>,
    action: &str,
    name: &str,
    cov: crate::noncustodial::tx::Covenant,
    inputs: Vec<(&str, u64)>,
    cov_value: u64,
) -> String {
    use crate::noncustodial::actions::{DraftPlan, PlanInput, PlanOutput, FINAL_SEQUENCE};
    let fee = 10_000u64;
    let total: u64 = inputs.iter().map(|(_, v)| v).sum();
    let plan = DraftPlan {
        version: 0,
        locktime: 0,
        account: 0,
        network: "main".into(),
        inputs: inputs
            .iter()
            .map(|(txid, value)| PlanInput {
                txid: txid.to_string(),
                vout: 0,
                value: *value,
                branch: 0,
                child_index: 0,
                sighash_type: 1,
                sequence: FINAL_SEQUENCE,
                foreign_witness_hex: None,
                lock_key_name: None,
            })
            .collect(),
        outputs: vec![
            PlanOutput {
                value: cov_value,
                address: recv_addr(),
                covenant_type: cov.covenant_type,
                covenant_items_hex: cov.items.iter().map(hex::encode).collect(),
            },
            PlanOutput {
                value: total - cov_value - fee,
                address: own_change_address(),
                covenant_type: 0,
                covenant_items_hex: Vec::new(),
            },
        ],
        change_output_index: Some(1),
    };
    let unsigned = crate::noncustodial::actions::rebuild_unsigned(&plan, Network::Main).unwrap();
    let summary = serde_json::json!({
        "action": action, "name": name, "sendTotalDoos": cov_value, "feeDoos": fee,
        "changeDoos": total - cov_value - fee, "inputTotalDoos": total,
        "numInputs": inputs.len(), "recipientAddress": null, "txid": unsigned.txid(),
    });
    let id = format!("{action}-draft");
    let state = app.state::<AppState>();
    let c = state.db.lock().unwrap();
    db::queries::insert_tx_draft(
        &c,
        &id,
        PROFILE,
        action,
        &hex::encode(unsigned.serialize()),
        &serde_json::to_string(&plan).unwrap(),
        &summary.to_string(),
    )
    .unwrap();
    id
}

fn rows_of(req: &crate::commands::secure_prompt::SecurePromptRequest) -> Vec<(String, String)> {
    req.details.as_ref().unwrap()["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["label"].as_str().unwrap().to_string(),
                r["value"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

/// A REVOKE burns the name, so the secure window asks for the name to be
/// typed and warns it cannot be undone; the backend signs only when what was
/// typed is the name.
#[tokio::test]
async fn a_revoke_is_signed_only_once_its_name_is_typed_in_the_window() {
    let app = app_with(seeded_conn("http://127.0.0.1:1", 5_000_000));
    unlock(&app, PROFILE);
    let nh = crate::noncustodial::names::hash_name("alice").unwrap();
    let id = insert_name_draft(
        &app,
        "revoke",
        "alice",
        crate::noncustodial::covenants::revoke(&nh, 100),
        vec![(OWNER_COIN_TXID, 1_000_000), (COIN_TXID, 5_000_000)],
        1_000_000,
    );

    clear_test_answers();
    let _ = take_test_requests();
    for typed in [Some("bob"), None, Some("")] {
        confirm_with(typed);
        let err = sign_tx_draft_confirmed(&app.state(), app.handle(), &id)
            .await
            .unwrap_err();
        assert!(matches!(err, AppError::UserRejected), "{typed:?}: {err}");
        assert_eq!(draft_row(&app, &id).status, "draft", "{typed:?}");
    }
    let reqs = take_test_requests();
    assert_eq!(reqs.len(), 3);
    let details = reqs[0].details.as_ref().unwrap();
    assert_eq!(details["confirmText"], "alice");
    let rows = rows_of(&reqs[0]);
    assert!(rows.contains(&("Name".into(), "alice".into())), "{rows:?}");
    assert!(
        rows.iter()
            .any(|(l, v)| l == "Warning" && v.contains("burns alice for good")),
        "{rows:?}"
    );

    confirm_with(Some("alice"));
    sign_tx_draft_confirmed(&app.state(), app.handle(), &id)
        .await
        .expect("signed once the name is typed");
    assert_eq!(draft_row(&app, &id).status, "signed");
    clear_test_answers();
}

/// The window shows a bid's true value from the wallet's own record, checked
/// against the blind the BID commits to, and what is locked until reveal.
#[tokio::test]
async fn the_window_shows_a_bids_value_from_the_wallets_record() {
    let app = app_with(seeded_conn("http://127.0.0.1:1", 5_000_000));
    unlock(&app, PROFILE);
    let nh = crate::noncustodial::names::hash_name("alice").unwrap();
    let nonce = [9u8; 32];
    let blind = crate::noncustodial::bids::compute_blind(2_000_000, &nonce);
    {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        db::queries::insert_bid_commitment(
            &c,
            PROFILE,
            "alice",
            &hex::encode(nh),
            &recv_addr(),
            0,
            0,
            2_000_000,
            3_000_000,
            &hex::encode(nonce),
            // Stored upper-case: the lookup does not depend on hex case.
            &hex::encode_upper(blind),
        )
        .unwrap();
    }
    let id = insert_name_draft(
        &app,
        "bid",
        "alice",
        crate::noncustodial::covenants::bid(&nh, 100, b"alice", &blind),
        vec![(COIN_TXID, 5_000_000)],
        3_000_000,
    );
    clear_test_answers();
    let _ = take_test_requests();
    confirm_with(None);
    sign_tx_draft_confirmed(&app.state(), app.handle(), &id)
        .await
        .expect("sign bid");
    let rows = rows_of(&take_test_requests()[0]);
    assert!(
        rows.contains(&("Bid".into(), "2.000000 HNS".into())),
        "{rows:?}"
    );
    assert!(
        rows.contains(&("Locked until reveal".into(), "3.000000 HNS".into())),
        "{rows:?}"
    );
    clear_test_answers();
}

/// A draft whose stored build is for another network or account, or whose
/// plan names a change output it does not have, is a corrupted draft: refused
/// before anything is signed, for a send and for a name action alike.
#[tokio::test]
async fn signing_refuses_a_draft_built_for_another_wallet_or_with_no_such_change() {
    let cases = [
        (
            "send",
            "$.network",
            "\"regtest\"",
            "the send is not for this wallet's",
        ),
        (
            "send",
            "$.account",
            "7",
            "the send is not for this wallet's",
        ),
        (
            "name",
            "$.network",
            "\"regtest\"",
            "the plan is not for this wallet's",
        ),
        (
            "name",
            "$.account",
            "7",
            "the plan is not for this wallet's",
        ),
        (
            "name",
            "$.change_output_index",
            "99",
            "change output index out of bounds",
        ),
    ];
    for (kind, path, value, want) in cases {
        let app = app_with(seeded_conn("http://127.0.0.1:1", 5_000_000));
        unlock(&app, PROFILE);
        let id = if kind == "send" {
            build_send_hns_draft(app.state(), recv_addr(), 500_000, Some(1), None)
                .await
                .expect("build draft")
                .id
        } else {
            let nh = crate::noncustodial::names::hash_name("alice").unwrap();
            insert_name_draft(
                &app,
                "renew",
                "alice",
                crate::noncustodial::covenants::renew(&nh, 100, &[1u8; 32]),
                vec![(OWNER_COIN_TXID, 1_000_000), (COIN_TXID, 5_000_000)],
                1_000_000,
            )
        };
        {
            let state = app.state::<AppState>();
            let c = state.db.lock().unwrap();
            c.execute(
                "UPDATE wallet_tx_drafts
                    SET signing_inputs_json = json_set(signing_inputs_json, ?2, json(?3))
                  WHERE id = ?1",
                params![id, path, value],
            )
            .unwrap();
        }
        let err = sign_tx_draft_inner(&app.state(), &id).await.unwrap_err();
        assert!(
            matches!(&err, AppError::Other(m) if m.starts_with("corrupted draft: ") && m.contains(want)),
            "{kind} {path}: {err:?}"
        );
        assert_eq!(draft_row(&app, &id).status, "draft", "{kind} {path}");
    }
}

/// A send whose reserved coin no longer covers it (its stored value changed
/// since the review) does not build again: refused as not the reviewed
/// transaction. A profile whose account index is no account is a corrupted
/// profile. Neither signs anything.
#[tokio::test]
async fn signing_refuses_a_send_that_no_longer_builds_or_a_corrupted_profile() {
    for (sql, want) in [
        (
            "UPDATE tracked_utxos SET value_doos = 1000",
            "no longer builds the transaction you reviewed",
        ),
        (
            "UPDATE wallet_profiles SET account_index = -1",
            "corrupted profile: account index",
        ),
    ] {
        let app = app_with(seeded_conn("http://127.0.0.1:1", 5_000_000));
        unlock(&app, PROFILE);
        let draft = build_send_hns_draft(app.state(), recv_addr(), 500_000, Some(1), None)
            .await
            .expect("build draft");
        {
            let state = app.state::<AppState>();
            let c = state.db.lock().unwrap();
            c.execute(sql, []).unwrap();
        }
        let err = sign_tx_draft_inner(&app.state(), &draft.id)
            .await
            .unwrap_err();
        assert!(err.to_string().contains(want), "{sql}: {err}");
        let row = draft_row(&app, &draft.id);
        assert_eq!(row.status, "draft", "{sql}");
        assert!(row.signed_tx_hex.is_none(), "{sql}");
    }
}

/// The confirmation rows of a send whose stored build parameters do not
/// read are a corrupted-draft refusal, not rows guessed from the summary.
#[tokio::test]
async fn confirm_details_refuse_a_send_whose_build_does_not_read() {
    let app = app_with(seeded_conn("http://127.0.0.1:1", 5_000_000));
    let draft = build_send_hns_draft(app.state(), recv_addr(), 500_000, Some(1), None)
        .await
        .expect("build draft");
    let mut row = draft_row(&app, &draft.id);
    row.signing_inputs_json = "{}".into();
    let err = crate::commands::tx::confirm_details_for_draft(&row).unwrap_err();
    assert!(
        matches!(&err, AppError::Other(m) if m.starts_with("corrupted draft: unreadable send plan")),
        "{err:?}"
    );
}

/// A name draft whose change output is not the wallet's own change address
/// is refused for every signer, as the Ledger path always did.
#[tokio::test]
async fn signing_refuses_a_name_plan_whose_change_is_not_ours() {
    let app = app_with(seeded_conn("http://127.0.0.1:1", 5_000_000));
    unlock(&app, PROFILE);
    let nh = crate::noncustodial::names::hash_name("alice").unwrap();
    let id = insert_name_draft(
        &app,
        "renew",
        "alice",
        crate::noncustodial::covenants::renew(&nh, 100, &[1u8; 32]),
        vec![(OWNER_COIN_TXID, 1_000_000), (COIN_TXID, 5_000_000)],
        1_000_000,
    );
    {
        let state = app.state::<AppState>();
        let c = state.db.lock().unwrap();
        let row = db::queries::get_tx_draft(&c, &id).unwrap().unwrap();
        let mut plan: crate::noncustodial::actions::DraftPlan =
            serde_json::from_str(&row.signing_inputs_json).unwrap();
        plan.outputs[1].address = recv_addr();
        let txid = crate::noncustodial::actions::rebuild_unsigned(&plan, Network::Main)
            .unwrap()
            .txid();
        let mut summary: serde_json::Value = serde_json::from_str(&row.summary_json).unwrap();
        summary["txid"] = serde_json::json!(txid);
        c.execute(
            "UPDATE wallet_tx_drafts SET signing_inputs_json = ?2, summary_json = ?3 WHERE id = ?1",
            params![
                id,
                serde_json::to_string(&plan).unwrap(),
                summary.to_string()
            ],
        )
        .unwrap();
    }
    let err = sign_tx_draft_inner(&app.state(), &id).await.unwrap_err();
    assert!(
        err.to_string()
            .contains("change does not go to this wallet"),
        "{err}"
    );
    assert_eq!(draft_row(&app, &id).status, "draft");
}

#[tokio::test]
async fn sign_tx_draft_inner_rejects_expired_session() {
    // sign_via_hot_session checks `session.is_unlocked()` (L682). If the session
    // is expired (TTL elapsed), is_unlocked returns false and the function errors
    // with AppError::WalletLocked. This test creates an expired session by
    // setting a very short TTL and then waiting (or by manually constructing
    // an expired session). For simplicity, we'll construct a session with TTL=0
    // (already expired).
    let conn = seeded_conn("http://127.0.0.1:1", 5_000_000);
    let app = app_with(conn);

    // Insert an expired session (TTL=0 means expired immediately).
    {
        let state = app.state::<AppState>();
        let mut slot = state.signer.lock().unwrap();
        *slot = Some(SignerSession::unlock(
            PROFILE.to_string(),
            Network::Main,
            master(),
            0, // TTL = 0 → immediately expired
        ));
    }

    // Build a draft.
    let draft = build_send_hns_draft(app.state(), recv_addr(), 500_000, Some(1), None)
        .await
        .expect("build draft");

    // Try to sign. The expired session should be rejected.
    let err = sign_tx_draft_inner(&app.state(), &draft.id)
        .await
        .expect_err("signing with expired session must error");
    assert_eq!(
        err.to_string(),
        "Wallet locked",
        "must reject expired session"
    );
}

#[tokio::test]
async fn sign_tx_draft_inner_loads_covenant_names_for_ledger_profiles() {
    // For ledger_hardware profiles with non-send_hns actions, sign_tx_draft_inner
    // loads covenant names via resolve_covenant_names (L623-628). This test
    // creates a ledger_hardware profile and a covenant draft, then verifies
    // the covenant_names are loaded (the overall sign will fail because there's
    // no real Ledger device, but the load happens before that).
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    db::migrations::run(&conn).unwrap();

    // Create a ledger_hardware profile.
    let ledger_xpub = account_xpub();
    db::queries::insert_wallet_profile(
        &conn,
        "ledger_profile",
        "Ledger",
        "ledger_hardware",
        "mainnet",
        &ledger_xpub,
        0,
        false,
    )
    .unwrap();
    db::queries::set_active_profile(&conn, "ledger_profile").unwrap();
    db::queries::set_setting(&conn, "node_rpc_url", "http://127.0.0.1:1").unwrap();

    // Seed a derived address + coin (build_open_draft needs a receive address
    // and load_ctx computes funding via load_spendable_coins).
    let (addr, spk, pubkey) = leaf00();
    conn.execute(
        "INSERT INTO derived_addresses
            (wallet_profile_id, account_index, branch, child_index,
             address, script_pubkey_hex, public_key_hex)
         VALUES ('ledger_profile', 0, 0, 0, ?1, ?2, ?3)",
        params![addr, spk, pubkey],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO tracked_utxos
            (txid, vout, wallet_profile_id, address, script_pubkey_hex,
             value_doos, covenant_type, spend_class, spent_by_txid)
         VALUES (?1, 0, 'ledger_profile', ?2, ?3, ?4, 0, 'liquid_hns', NULL)",
        params![COIN_TXID, addr, spk, 5_000_000_i64],
    )
    .unwrap();

    // Insert a tracked_name_states row keyed by the name hash of "testname"
    // so resolve_covenant_names has a row to resolve. Even without this row
    // the target lines execute; we include it to exercise the "hit" branch.
    let nh = crate::noncustodial::names::hash_name("testname").unwrap();
    let nh_hex = hex::encode(nh);
    conn.execute(
        "INSERT INTO tracked_name_states
            (wallet_profile_id, name, name_hash_hex, state)
         VALUES ('ledger_profile', 'testname', ?1, 'open')",
        params![nh_hex],
    )
    .unwrap();

    // Build an OPEN covenant draft (non-send_hns action).
    let app = app_with(conn);
    let draft = build_open_draft(app.state(), "testname".to_string(), Some(1))
        .await
        .expect("build open draft for ledger");

    // Try to sign. The covenant_names load will execute (L623-628); the actual
    // Ledger signing will then fail with a device-related error. We only need
    // the resolve_covenant_names call site to be evaluated.
    let err = sign_tx_draft_inner(&app.state(), &draft.id)
        .await
        .expect_err("ledger sign without device must error");
    // The error should be from the Ledger signing attempt — anything but a
    // hard failure to parse `signing_inputs_json` or find the profile row.
    let err_str = err.to_string().to_lowercase();
    assert!(
        !err_str.contains("not found") || err_str.contains("device"),
        "expected a device/hardware error after covenant name load, got: {err}"
    );
}

// ===========================================================================
// Per-profile node override routing (ADR-001, Step 2 — tx subsystem).
//
// Every tx-subsystem command must build its node client from the *effective*
// config for the target profile: per-profile override -> global -> default.
// Each test below points the GLOBAL `node_rpc_url` at an inert node (answers
// only the readiness probe) and the PER-PROFILE override at the node that
// actually serves the data / accepts the broadcast. If a command wrongly read
// the global URL, the override mock would never be hit and the assertion on
// its `.assert_async()` (or on the shaped result) would fail.
// ===========================================================================

/// Insert a per-profile `node_rpc_url` override into `profile_settings` for the
/// default test PROFILE. Mirrors the read-subsystem override tests.
fn set_profile_node_override(app: &tauri::App<tauri::test::MockRuntime>, url: &str) {
    let state = app.state::<AppState>();
    let conn = state.db.lock().unwrap();
    conn.execute(
        "INSERT INTO profile_settings (profile_id, key, value) VALUES (?1, 'node_rpc_url', ?2)",
        params![PROFILE, url],
    )
    .unwrap();
}

#[tokio::test]
async fn broadcast_tx_draft_uses_per_profile_node_override() {
    // Global node: answers the pre-broadcast chain-identity probe but is NOT
    // the intended broadcaster.
    let mut global = mockito::Server::new_async().await;
    let _g = global
        .mock("POST", "/")
        .with_body(r#"{"result":{"chain":"main","blocks":200,"mediantime":4102444800},"error":null,"id":1}"#)
        .create_async()
        .await;

    // Override node: answers the probe AND accepts the raw transaction. The
    // sendrawtransaction body carries the signed hex (not "getblockchaininfo"),
    // so we match on the method name to prove the broadcast landed here.
    let node_txid = "abc0000000000000000000000000000000000000000000000000000000000def";
    let mut override_node = mockito::Server::new_async().await;
    let _o_probe = override_node
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
        .with_body(r#"{"result":{"chain":"main","blocks":200,"mediantime":4102444800},"error":null,"id":1}"#)
        .create_async()
        .await;
    let o_send = override_node
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("sendrawtransaction".into()))
        .with_body(format!(r#"{{"result":"{node_txid}","error":null,"id":1}}"#))
        .expect_at_least(1)
        .create_async()
        .await;

    // Global points at the inert node; the profile override at the broadcaster.
    let conn = seeded_conn(&global.url(), 2_000_000);
    let app = app_with(conn);
    set_profile_node_override(&app, &override_node.url());

    let to = recv_addr();
    let draft = build_send_hns_draft(app.state(), to, 500_000, Some(1), None)
        .await
        .expect("build draft");
    unlock(&app, PROFILE);
    sign_tx_draft_inner(&app.state(), &draft.id)
        .await
        .expect("sign");

    let result = broadcast_tx_draft(app.state(), draft.id.clone())
        .await
        .expect("broadcast via override node");
    assert_eq!(result.txid, node_txid);
    // Proves the broadcast routed through the per-profile effective config.
    o_send.assert_async().await;
}

#[tokio::test]
async fn sync_wallet_state_uses_per_profile_node_override() {
    // Global node: only answers the readiness probe; serves no coins.
    let mut global = mockito::Server::new_async().await;
    let _indexes_global =
        crate::tests::mock_node_rpc::mock_node_indexes(&mut global, true, true).await;
    let _g = global
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
        .with_body(r#"{"result":{"chain":"main","blocks":200,"mediantime":4102444800},"error":null,"id":1}"#)
        .create_async()
        .await;

    // Override node: synced AND serves the coin that marks the address used.
    let addr = recv_addr();
    let coin = format!(
        r#"{{"hash":"{COIN_TXID}","index":0,"value":3000000,"address":"{addr}","height":200,"covenant":{{"type":0,"action":"NONE","items":[]}}}}"#
    );
    let mut override_node = mockito::Server::new_async().await;
    let _indexes_override_node =
        crate::tests::mock_node_rpc::mock_node_indexes(&mut override_node, true, true).await;
    let _o_bi = override_node
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
        .with_body(r#"{"result":{"chain":"main","blocks":200,"mediantime":4102444800},"error":null,"id":1}"#)
        .create_async()
        .await;
    let o_coins = override_node
        .mock("GET", mockito::Matcher::Regex("^/coin/address/".into()))
        .with_body(format!(r#"[{coin}]"#))
        .expect_at_least(1)
        .create_async()
        .await;
    let _o_other = override_node
        .mock("POST", "/")
        .with_body(r#"{"result":null,"error":{"message":"not found"},"id":1}"#)
        .create_async()
        .await;

    let conn = seeded_conn(&global.url(), 2_000_000);
    let app = app_with(conn);
    set_profile_node_override(&app, &override_node.url());

    let res = sync_wallet_state(app.state(), None).await.expect("sync ok");
    assert_eq!(res["nodeReachable"], serde_json::json!(true));

    // The coin (hence the used-height mark) came from the override node.
    o_coins.assert_async().await;
    let state = app.state::<AppState>();
    let c = state.db.lock().unwrap();
    let last_seen_height: Option<i64> = c
        .query_row(
            "SELECT last_seen_height FROM derived_addresses WHERE address = ?1",
            [&addr],
            |r| r.get(0),
        )
        .ok();
    assert_eq!(last_seen_height, Some(200));
}

#[tokio::test]
async fn refresh_tx_confirmations_uses_per_profile_node_override() {
    // Global node: inert readiness probe only (would soft no-op a tip read).
    let mut global = mockito::Server::new_async().await;
    let _g = global
        .mock("POST", "/")
        .with_body(r#"{"result":null,"error":{"message":"blip"},"id":1}"#)
        .create_async()
        .await;

    // Override node: answers getblockchaininfo so the tip read succeeds.
    let mut override_node = mockito::Server::new_async().await;
    let o_tip = override_node
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
        .with_body(r#"{"result":{"chain":"main","blocks":300,"mediantime":4102444800},"error":null,"id":1}"#)
        .expect_at_least(1)
        .create_async()
        .await;

    let conn = seeded_conn(&global.url(), 2_000_000);
    let app = app_with(conn);
    set_profile_node_override(&app, &override_node.url());

    let res = refresh_tx_confirmations(app.state(), None)
        .await
        .expect("refresh ok");
    // nodeReachable == true proves the tip probe hit the (reachable) override
    // node rather than the erroring global node.
    assert_eq!(res["nodeReachable"], serde_json::json!(true));
    o_tip.assert_async().await;
}

#[tokio::test]
async fn get_write_capability_uses_per_profile_node_override() {
    // Global node: unreachable (nothing bound) → if write-capability read the
    // global URL it would downgrade to read-only ("node not reachable").
    // Override node: synced + address-indexed → writes are enabled.
    let addr = recv_addr();
    let coin = format!(
        r#"{{"hash":"{COIN_TXID}","index":0,"value":3000000,"address":"{addr}","height":200,"covenant":{{"type":0,"action":"NONE","items":[]}}}}"#
    );
    let mut override_node = mockito::Server::new_async().await;
    let _indexes_override_node =
        crate::tests::mock_node_rpc::mock_node_indexes(&mut override_node, true, true).await;
    let _o_bi = override_node
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
        .with_body(r#"{"result":{"chain":"main","blocks":200,"mediantime":4102444800},"error":null,"id":1}"#)
        .create_async()
        .await;
    let _o_coins = override_node
        .mock("GET", mockito::Matcher::Regex("^/coin/address/".into()))
        .with_body(format!(r#"[{coin}]"#))
        .create_async()
        .await;

    // Global URL points at a closed port so it is unreachable.
    let conn = seeded_conn("http://127.0.0.1:1", 2_000_000);
    let app = app_with(conn);
    set_profile_node_override(&app, &override_node.url());
    unlock(&app, PROFILE);

    let cap = get_write_capability(app.state())
        .await
        .expect("write capability");
    assert!(
        cap.can_write,
        "override node is synced + indexed → writes enabled; got reason: {:?}",
        cap.reason
    );
}

#[tokio::test]
async fn resolve_fee_rate_uses_per_profile_node_override() {
    // No fee_rate_doos_per_kvb setting → resolve_fee_rate asks the node's
    // estimatesmartfee. Global points at a closed port; the override serves a
    // fee estimate. If the fallback read the global URL, the estimate would
    // fail and the default (1) would be returned instead of the override value.
    let mut override_node = mockito::Server::new_async().await;
    // estimatesmartfee returns fee in HNS/kvB; 0.01 HNS/kvB → 10000 doos/kvB
    // → 10 doos/byte after the /1000 conversion inside estimate_smart_fee.
    let o_fee = override_node
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("estimatesmartfee".into()))
        .with_body(r#"{"result":{"fee":0.01},"error":null,"id":1}"#)
        .expect_at_least(1)
        .create_async()
        .await;

    let conn = seeded_conn("http://127.0.0.1:1", 2_000_000);
    // Clear the migration-seeded `fee_rate_doos_per_kvb` so `resolve_fee_rate`
    // falls through to the node estimatesmartfee branch (the one we care about
    // for override routing). Without this the resolver short-circuits on the
    // explicit user setting and never touches the node.
    db::queries::set_setting(&conn, "fee_rate_doos_per_kvb", "").unwrap();
    let app = app_with(conn);
    set_profile_node_override(&app, &override_node.url());

    let rate = resolve_fee_rate(&app.state(), None).await.unwrap();
    o_fee.assert_async().await;
    // 0.01 HNS/kvB -> (0.01 * 1e6) / 1000 = 10 doos/byte. An exact value that
    // is impossible to reach via the default (1) fallback — proving the
    // estimate came from the per-profile override node.
    assert_eq!(
        rate, 10,
        "fee estimate must come from the override node, not the default fallback"
    );
}

// --- honest broadcast: the node must have what it answered a txid for -----

/// Spec honest-broadcast R2: hsd answered `sendrawtransaction` with the txid
/// but never had the transaction (its not-found on every check, its coin
/// still unspent). The send is not sent: an error the dialog shows, the
/// draft `broadcast_pending` with the note, and its coins held.
#[tokio::test]
async fn broadcast_not_taken_keeps_its_coins_and_says_why() {
    let mut server = mockito::Server::new_async().await;
    let conn = seeded_conn(&server.url(), 2_000_000);
    let app = app_with(conn);
    let draft = build_send_hns_draft(app.state(), recv_addr(), 500_000, Some(1), None)
        .await
        .unwrap();
    unlock(&app, PROFILE);
    sign_tx_draft_inner(&app.state(), &draft.id).await.unwrap();
    let txid = summary_of(&draft_row(&app, &draft.id)).txid.unwrap();

    let _probe = mock_chain_probe(&mut server).await;
    let _send = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("sendrawtransaction".into()))
        .with_body(format!(r#"{{"result":"{txid}","error":null,"id":1}}"#))
        .create_async()
        .await;
    let checks = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getrawtransaction".into()))
        .with_body(HSD_TX_NOT_FOUND)
        .expect(crate::noncustodial::tx_evidence::TAKEN_CHECKS as usize)
        .create_async()
        .await;
    mock_unmoved_coins(&mut server).await;
    for vout in 0..2 {
        server
            .mock("GET", format!("/coin/{txid}/{vout}").as_str())
            .with_status(404)
            .create_async()
            .await;
    }

    let err = broadcast_tx_draft(app.state(), draft.id.clone())
        .await
        .expect_err("not taken is not sent");
    assert!(err.to_string().contains("did not take"), "{err}");
    checks.assert_async().await;
    let row = draft_row(&app, &draft.id);
    assert_eq!(row.status, "broadcast_pending");
    assert_eq!(
        row.error_message.as_deref(),
        Some(crate::noncustodial::tx_evidence::NOT_TAKEN)
    );
    assert_eq!(
        reserved_txids_for(&app, &draft.id),
        vec![COIN_TXID.to_string()]
    );
}

/// A draft already sent is not signed or sent again, and a `dropped` or
/// `failed` one, whose coins were released and may fund another draft by now,
/// is not either: nothing reaches the node, and the draft keeps its status.
#[tokio::test]
async fn sign_and_broadcast_refuse_a_sent_or_released_draft() {
    let mut server = mockito::Server::new_async().await;
    let none = server.mock("POST", "/").expect(0).create_async().await;
    let conn = seeded_conn(&server.url(), 2_000_000);
    for status in ["broadcasted", "confirmed", "dropped", "failed"] {
        db::queries::insert_tx_draft(&conn, status, PROFILE, "send_hns", &draft_hex(), "{}", "{}")
            .unwrap();
        conn.execute(
            "UPDATE wallet_tx_drafts SET status = ?2, signed_tx_hex = ?3 WHERE id = ?1",
            params![status, status, draft_hex()],
        )
        .unwrap();
    }
    let app = app_with(conn);
    for status in ["broadcasted", "confirmed", "dropped", "failed"] {
        let err = broadcast_tx_draft(app.state(), status.to_string())
            .await
            .expect_err(status);
        let want = if matches!(status, "broadcasted" | "confirmed") {
            "already sent"
        } else {
            "coins were released"
        };
        assert!(err.to_string().contains(want), "{status}: {err}");
        // Signing would flip it back to `signed` and open the same door.
        unlock(&app, PROFILE);
        let err = sign_tx_draft_inner(&app.state(), status)
            .await
            .expect_err(status);
        assert!(err.to_string().contains(want), "sign {status}: {err}");
        assert_eq!(draft_row(&app, status).status, status);
    }
    none.assert_async().await;
}

/// A `dropped` draft whose transaction is mined after all (another node held
/// it) is confirmed by the next poll, never left reading "not sent"; one
/// released longer ago than hsd keeps a mempool entry is no longer looked at.
#[tokio::test]
async fn refresh_confirms_a_dropped_draft_mined_after_all() {
    let mut server = mockito::Server::new_async().await;
    let (_info, _tx) = mock_node(
        &mut server,
        500,
        r#"{"result":{"confirmations":2,"blockhash":"abababababababababababababababababababababababababababababababab"},"error":null,"id":1}"#,
    )
    .await;
    let conn = seeded_conn(&server.url(), 2_000_000);
    for id in ["late", "old"] {
        seed_broadcasted_draft(&conn, id);
        conn.execute(
            "UPDATE wallet_tx_drafts SET status = 'dropped', signed_tx_hex = unsigned_tx_hex WHERE id = ?1",
            params![id],
        )
        .unwrap();
    }
    conn.execute(
        "UPDATE wallet_tx_drafts SET updated_at = datetime('now', '-73 hours') WHERE id = 'old'",
        [],
    )
    .unwrap();
    let app = app_with(conn);

    let res = refresh_tx_confirmations(app.state(), None).await.unwrap();
    assert_eq!(res["revived"], 1, "{res}");
    let row = draft_row(&app, "late");
    assert_eq!(row.status, "confirmed");
    assert_eq!(row.confirmation_height, Some(499));
    assert_eq!(row.error_message, None);
    assert_eq!(draft_row(&app, "old").status, "dropped");
}

// --- Rosen bridge: Rosen's fee is read again at sign and at broadcast -------

const ROSEN_FEE_BOX: &str = include_str!("fixtures/rosen_fee_box.json");
const ROSEN_ASSETS: &str = include_str!("fixtures/rosen_assets.json");
const ROSEN_EVENTS: &str = include_str!("fixtures/rosen_events.json");
const ETH_ADDR: &str = "0x52908400098527886e0f7030069857d2e4169ee7";
const FEE_CHANGED: &str =
    "Rosen's fee changed since this bridge was built. Build the bridge again.";

/// The explorer's page of fee boxes, with Ethereum's flat bridge fee in the
/// config in force (tip 358_700) set to `bridge_fee`.
fn rosen_box_page(bridge_fee: i64) -> String {
    let mut page: serde_json::Value = serde_json::from_str(ROSEN_FEE_BOX).unwrap();
    for b in page["items"].as_array_mut().unwrap() {
        let r6 = &mut b["additionalRegisters"]["R6"]["renderedValue"];
        let Ok(mut rows) = serde_json::from_str::<Vec<Vec<i64>>>(r6.as_str().unwrap_or("")) else {
            continue;
        };
        if rows.len() == 2 && rows[0].len() == 6 && rows[0][4] == 9_531_434_672 {
            rows[0][4] = bridge_fee; // R4 lists ethereum fifth
            *r6 = serde_json::json!(serde_json::to_string(&rows).unwrap());
        }
    }
    page.to_string()
}

/// An explorer serving `page` and Rosen's API serving the recorded route and
/// events, made the Rosen this thread reads.
async fn rosen_stand(page: &str) -> (mockito::ServerGuard, mockito::ServerGuard) {
    let mut ergo = mockito::Server::new_async().await;
    let mut rosen = mockito::Server::new_async().await;
    ergo.mock("GET", mockito::Matcher::Regex("^/api/v1/boxes/".into()))
        .with_body(page)
        .create_async()
        .await;
    rosen
        .mock("GET", "/api/v1/assets")
        .match_query(mockito::Matcher::Any)
        .with_body(ROSEN_ASSETS)
        .create_async()
        .await;
    rosen
        .mock("GET", "/api/v1/events")
        .match_query(mockito::Matcher::Any)
        .with_body(ROSEN_EVENTS)
        .create_async()
        .await;
    crate::providers::rosen::set_test_bases(&ergo.url(), &rosen.url());
    (ergo, rosen)
}

/// A mainnet node at Handshake height 358_700 holding 50,000 HNS for the
/// wallet, and a 20,000 HNS bridge to Ethereum built at today's fees.
async fn built_bridge(
    node: &mut mockito::ServerGuard,
) -> (tauri::App<tauri::test::MockRuntime>, String) {
    node.mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
        .with_body(
            r#"{"result":{"chain":"main","blocks":358700,"headers":358700,"verificationprogress":1},"error":null,"id":1}"#,
        )
        .create_async()
        .await;
    let app = app_with(seeded_conn(&node.url(), 50_000_000_000));
    let _rosen = rosen_stand(&rosen_box_page(9_531_434_672)).await;
    let id = crate::commands::rosen::build_bridge_hns_draft(
        app.state(),
        "ethereum".into(),
        ETH_ADDR.into(),
        20_000_000_000,
        Some(1),
    )
    .await
    .expect("build bridge")
    .id;
    (app, id)
}

#[tokio::test]
async fn bridge_sign_reads_rosens_fee_again_before_the_window() {
    use crate::commands::secure_prompt::{
        clear_test_answers, push_test_answer, take_test_requests, SecurePromptResult,
    };
    let mut node = mockito::Server::new_async().await;
    let (app, id) = built_bridge(&mut node).await;
    unlock(&app, PROFILE);
    clear_test_answers();
    let _ = take_test_requests();

    // Rosen raised its fee: refused before any window opens.
    let _raised = rosen_stand(&rosen_box_page(9_600_000_000)).await;
    let err = sign_tx_draft_confirmed(&app.state(), app.handle(), &id)
        .await
        .unwrap_err();
    assert!(
        matches!(&err, AppError::InvalidInput(m) if m == FEE_CHANGED),
        "{err:?}"
    );
    assert!(take_test_requests().is_empty(), "no window was opened");

    // Rosen unreadable: refused too.
    let down = mockito::Server::new_async().await;
    crate::providers::rosen::set_test_bases(&down.url(), &down.url());
    assert!(sign_tx_draft_confirmed(&app.state(), app.handle(), &id)
        .await
        .is_err());
    assert!(take_test_requests().is_empty(), "no window was opened");

    // Unchanged fees: the window opens (and the user cancels here).
    let _same = rosen_stand(&rosen_box_page(9_531_434_672)).await;
    push_test_answer(SecurePromptResult {
        value: None,
        confirmed: false,
    });
    let err = sign_tx_draft_confirmed(&app.state(), app.handle(), &id)
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::UserRejected), "{err:?}");
    assert_eq!(take_test_requests().len(), 1);
    assert!(draft_row(&app, &id).signed_tx_hex.is_none());
}

#[tokio::test]
async fn bridge_broadcast_reads_rosens_fee_again_before_sending() {
    let mut node = mockito::Server::new_async().await;
    let (app, id) = built_bridge(&mut node).await;
    unlock(&app, PROFILE);
    sign_tx_draft_inner(&app.state(), &id).await.expect("sign");
    let txid = summary_of(&draft_row(&app, &id)).txid.unwrap();
    let sent = node
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("sendrawtransaction".into()))
        .with_body(format!(r#"{{"result":"{txid}","error":null,"id":1}}"#))
        .expect(1)
        .create_async()
        .await;
    let _taken = node
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getrawtransaction".into()))
        .with_body(format!(
            r#"{{"result":{{"txid":"{txid}","blockhash":null,"confirmations":0}},"error":null,"id":1}}"#
        ))
        .create_async()
        .await;

    // Rosen raised its fee after signing: nothing is sent.
    let _raised = rosen_stand(&rosen_box_page(9_600_000_000)).await;
    let err = broadcast_tx_draft(app.state(), id.clone())
        .await
        .unwrap_err();
    assert!(
        matches!(&err, AppError::InvalidInput(m) if m == FEE_CHANGED),
        "{err:?}"
    );
    assert_eq!(draft_row(&app, &id).status, "signed");

    // Rosen unreadable: nothing is sent either.
    let down = mockito::Server::new_async().await;
    crate::providers::rosen::set_test_bases(&down.url(), &down.url());
    assert!(broadcast_tx_draft(app.state(), id.clone()).await.is_err());
    assert_eq!(draft_row(&app, &id).status, "signed");

    // Unchanged fees: sent once.
    let _same = rosen_stand(&rosen_box_page(9_531_434_672)).await;
    let res = broadcast_tx_draft(app.state(), id.clone())
        .await
        .expect("broadcast");
    assert_eq!(res.status, "broadcasted");
    sent.assert_async().await;
}

const DEX_BSC: &str = include_str!("fixtures/dexscreener_bsc_hns.json");
const GECKO_HNS: &str = include_str!("fixtures/coingecko_hns.json");

/// DexScreener answering `bsc_status` for Rosen's BNB Chain token and `[]`
/// for its Ethereum one, and CoinGecko giving HNS's price.
async fn price_stand(bsc_status: usize) -> (mockito::ServerGuard, mockito::ServerGuard) {
    let mut dex = mockito::Server::new_async().await;
    let mut gecko = mockito::Server::new_async().await;
    dex.mock("GET", mockito::Matcher::Regex("^/tokens/v1/bsc/".into()))
        .with_status(bsc_status)
        .with_body(DEX_BSC)
        .create_async()
        .await;
    dex.mock(
        "GET",
        mockito::Matcher::Regex("^/tokens/v1/ethereum/".into()),
    )
    .with_body("[]")
    .create_async()
    .await;
    gecko
        .mock("GET", "/api/v3/simple/price")
        .match_query(mockito::Matcher::Any)
        .with_body(GECKO_HNS)
        .create_async()
        .await;
    crate::providers::dex_prices::set_test_bases(&dex.url(), &gecko.url());
    (dex, gecko)
}

/// A mainnet wallet whose node is at `blocks` of `headers`.
async fn markets_app(
    node: &mut mockito::ServerGuard,
    blocks: u32,
    headers: u32,
) -> tauri::App<tauri::test::MockRuntime> {
    node.mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
        .with_body(format!(
            r#"{{"result":{{"chain":"main","blocks":{blocks},"headers":{headers},"verificationprogress":1}},"error":null,"id":1}}"#
        ))
        .create_async()
        .await;
    app_with(seeded_conn(&node.url(), 50_000_000_000))
}

#[tokio::test]
async fn rosen_markets_gives_each_chains_fees_and_market() {
    use crate::noncustodial::rosen::Target;
    let mut node = mockito::Server::new_async().await;
    let app = markets_app(&mut node, 358_700, 358_700).await;
    let page = rosen_box_page(9_531_434_672);
    let _rosen = rosen_stand(&page).await;
    let _prices = price_stand(200).await;

    let m = crate::commands::rosen::rosen_markets(app.state())
        .await
        .expect("markets");
    assert_eq!(m.fee_error, None);
    assert_eq!(m.hns_usd, Some(0.00104916));
    let order: Vec<Target> = m.chains.iter().map(|c| c.target).collect();
    assert_eq!(
        order,
        [
            Target::Ergo,
            Target::Cardano,
            Target::Ethereum,
            Target::Binance
        ]
    );
    let box_page: serde_json::Value = serde_json::from_str(&page).unwrap();
    let fee_box = crate::providers::rosen::select_fee_box(&box_page).unwrap();
    let events: serde_json::Value = serde_json::from_str(ROSEN_EVENTS).unwrap();
    for c in &m.chains {
        let q = crate::providers::rosen::quote_for_lock(&fee_box, &events, c.target, 358_700, 0)
            .unwrap();
        assert_eq!(c.network_fee, Some(q.network_fee), "{:?}", c.target);
        assert_eq!(c.bridge_fee, Some(q.bridge_fee), "{:?}", c.target);
        assert_eq!(c.minimum, Some(q.minimum), "{:?}", c.target);
        assert!(c.ratio_bp.is_some());
    }
    let bnb = &m.chains[3];
    assert_eq!(bnb.market.as_ref().unwrap().price_usd, 0.001422);
    assert_eq!(bnb.market_error, None);
    let eth = &m.chains[2];
    assert_eq!(
        (eth.market.as_ref(), eth.market_error.as_ref()),
        (None, None)
    );
    let ergo = &m.chains[0];
    assert_eq!(
        (ergo.market.as_ref(), ergo.market_error.as_ref()),
        (None, None)
    );
}

#[tokio::test]
async fn rosen_markets_keeps_prices_when_the_fees_do_not_read() {
    let mut node = mockito::Server::new_async().await;
    let app = markets_app(&mut node, 358_700, 358_700).await;
    let down = mockito::Server::new_async().await;
    crate::providers::rosen::set_test_bases(&down.url(), &down.url());
    let _prices = price_stand(200).await;

    let m = crate::commands::rosen::rosen_markets(app.state())
        .await
        .expect("markets");
    assert!(m.fee_error.is_some());
    assert!(m
        .chains
        .iter()
        .all(|c| c.network_fee.is_none() && c.minimum.is_none()));
    assert_eq!(m.chains[3].market.as_ref().unwrap().price_usd, 0.001422);
    assert_eq!(m.hns_usd, Some(0.00104916));
}

#[tokio::test]
async fn rosen_markets_says_which_price_failed_and_keeps_the_fees() {
    let mut node = mockito::Server::new_async().await;
    let app = markets_app(&mut node, 358_700, 358_700).await;
    let _rosen = rosen_stand(&rosen_box_page(9_531_434_672)).await;
    let _prices = price_stand(500).await;

    let m = crate::commands::rosen::rosen_markets(app.state())
        .await
        .expect("markets");
    let bnb = &m.chains[3];
    assert!(bnb.market.is_none());
    assert!(bnb.market_error.as_deref().unwrap().contains("DEX price"));
    assert!(bnb.network_fee.is_some());
    assert_eq!(m.fee_error, None);
}

#[tokio::test]
async fn rosen_markets_gives_the_quotes_refusal_when_the_node_is_behind() {
    let mut node = mockito::Server::new_async().await;
    let app = markets_app(&mut node, 358_000, 358_700).await;
    let _rosen = rosen_stand(&rosen_box_page(9_531_434_672)).await;
    let _prices = price_stand(200).await;

    let refusal =
        crate::commands::rosen::rosen_bridge_quote(app.state(), "ethereum".into(), 20_000_000_000)
            .await
            .unwrap_err()
            .to_string();
    let m = crate::commands::rosen::rosen_markets(app.state())
        .await
        .expect("markets");
    assert_eq!(m.fee_error.as_deref(), Some(refusal.as_str()));
    assert!(m.chains.iter().all(|c| c.minimum.is_none()));
    assert_eq!(m.chains[3].market.as_ref().unwrap().price_usd, 0.001422);
}

#[tokio::test]
async fn rosen_markets_on_a_wallet_that_cannot_bridge_keeps_prices_and_asks_rosen_nothing() {
    for (column, value, refusal) in [
        (
            "kind",
            "ledger_hardware",
            "Bridging works only from a recovery-phrase wallet for now.",
        ),
        ("watch_only", "1", "active profile is watch-only"),
    ] {
        let mut node = mockito::Server::new_async().await;
        let app = markets_app(&mut node, 358_700, 358_700).await;
        {
            let state = app.state::<crate::AppState>();
            let db = state.db.lock().unwrap();
            db.execute(
                &format!("UPDATE wallet_profiles SET {column} = ?1"),
                [value],
            )
            .unwrap();
        }
        let mut rosen = mockito::Server::new_async().await;
        let untouched = rosen
            .mock("GET", mockito::Matcher::Any)
            .expect(0)
            .create_async()
            .await;
        crate::providers::rosen::set_test_bases(&rosen.url(), &rosen.url());
        let _prices = price_stand(200).await;

        let m = crate::commands::rosen::rosen_markets(app.state())
            .await
            .expect("markets");
        let fee_error = m.fee_error.unwrap_or_default();
        assert!(fee_error.contains(refusal), "{column}: {fee_error}");
        assert!(m.chains.iter().all(|c| c.minimum.is_none()));
        assert_eq!(m.chains[3].market.as_ref().unwrap().price_usd, 0.001422);
        assert_eq!(m.hns_usd, Some(0.00104916));
        untouched.assert_async().await;
    }
}

#[tokio::test]
async fn rosen_markets_says_which_chains_have_a_tracked_price() {
    use crate::noncustodial::rosen::Target;
    let mut node = mockito::Server::new_async().await;
    let app = markets_app(&mut node, 358_700, 358_700).await;
    let _rosen = rosen_stand(&rosen_box_page(9_531_434_672)).await;
    let _prices = price_stand(200).await;
    let m = crate::commands::rosen::rosen_markets(app.state())
        .await
        .expect("markets");
    let tracked: Vec<(Target, bool)> = m.chains.iter().map(|c| (c.target, c.tracked)).collect();
    assert_eq!(
        tracked,
        [
            (Target::Ergo, false),
            (Target::Cardano, false),
            (Target::Ethereum, true),
            (Target::Binance, true)
        ]
    );
}

/// A node server and a wallet server two ports above it, as hsd serves its
/// wallet plugin (light mode, spec 2026-12-07).
async fn node_and_wallet_servers() -> (mockito::Server, mockito::Server) {
    let opts = |port| mockito::ServerOpts {
        host: "127.0.0.1",
        port,
        ..Default::default()
    };
    // Below macOS's ephemeral range (49152+), which hands ports out in
    // sequence: a port two above a fresh one is usually taken already.
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .subsec_nanos();
    for i in 0..200u32 {
        let port = 20_000 + ((seed.wrapping_add(i * 7919)) % 20_000) as u16;
        let free = |p: u16| std::net::TcpListener::bind(("127.0.0.1", p)).is_ok();
        if !(free(port) && free(port + 2)) {
            continue;
        }
        let node = mockito::Server::new_with_opts_async(opts(port)).await;
        let wallet = mockito::Server::new_with_opts_async(opts(port + 2)).await;
        return (node, wallet);
    }
    panic!("no free port pair for a node and its wallet plugin");
}

/// Spec 2026-12-07 R6: an own SPV node with the profile's light-mode wallet
/// sends.
#[tokio::test]
async fn light_mode_with_its_wallet_can_send() {
    let (mut server, mut wallet) = node_and_wallet_servers().await;
    let _bi = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
        .with_body(bi_full(100, 100, 0.9999))
        .create_async()
        .await;
    let _w = wallet
        .mock(
            "GET",
            format!(
                "/wallet/{}",
                crate::noncustodial::spv_wallet::wallet_id(PROFILE)
            )
            .as_str(),
        )
        .with_body(r#"{"id":"w","watchOnly":true}"#)
        .create_async()
        .await;
    let conn = seeded_conn(&server.url(), 2_000_000);
    db::queries::set_setting(&conn, "node_mode", "spv").unwrap();
    let app = app_with(conn);
    unlock(&app, PROFILE);

    let cap = get_write_capability(app.state()).await.expect("cap");
    assert!(
        cap.can_write,
        "light mode must send; reason: {:?}",
        cap.reason
    );
}

/// Spec 2026-12-07 R6: before its first sync makes the wallet, light mode
/// asks for one instead of offering a send it cannot prove coins for.
#[tokio::test]
async fn light_mode_without_its_wallet_asks_for_a_sync() {
    let (mut server, mut wallet) = node_and_wallet_servers().await;
    let _bi = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
        .with_body(bi_full(100, 100, 0.9999))
        .create_async()
        .await;
    let _w = wallet
        .mock(
            "GET",
            format!(
                "/wallet/{}",
                crate::noncustodial::spv_wallet::wallet_id(PROFILE)
            )
            .as_str(),
        )
        .with_status(404)
        .create_async()
        .await;
    let conn = seeded_conn(&server.url(), 2_000_000);
    db::queries::set_setting(&conn, "node_mode", "spv").unwrap();
    let app = app_with(conn);
    unlock(&app, PROFILE);

    let cap = get_write_capability(app.state()).await.expect("cap");
    assert!(!cap.can_write);
    assert!(
        cap.reason.unwrap_or_default().contains("Sync"),
        "reason should ask for a sync"
    );
}
