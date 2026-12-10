//! The exchange commands' private helpers: the Bitcoin fee rate asked of the
//! sources, the secure window's rate row, HNS amounts, the gates a command
//! passes before it trades, and the best-effort lock announcement. Loaded as
//! a child module of `commands::exchange`, since none of these is visible
//! from `crate::tests`.

use std::collections::HashMap;

use bitcoin::block::Header;
use bitcoin::{Address, BlockHash, OutPoint, Transaction, TxMerkleNode, Txid};
use tauri::test::{mock_builder, mock_context, noop_assets};
use tauri::Manager;

use super::*;
use crate::exchange_io::btc_source::{Outspend, SourceUtxo};
use crate::noncustodial::rpc::NodeRpcClient;
use crate::tests::command_helpers::{mnemonic_profile_db, set_profile_override};
use crate::tests::exchange_fixture as fx;

// ------------------------------------------------------------- fee rates

/// A source that answers only the two rate questions.
struct Rates {
    fee: Result<u64, &'static str>,
    floor: Result<u64, &'static str>,
}

fn src(fee: Result<u64, &'static str>, floor: Result<u64, &'static str>) -> Box<dyn BtcSource> {
    Box::new(Rates { fee, floor })
}

#[async_trait::async_trait]
impl BtcSource for Rates {
    fn label(&self) -> String {
        "rates".into()
    }
    async fn tip(&self) -> Result<(u64, u64), AppError> {
        unimplemented!("rates only")
    }
    async fn raw_tx(&self, _: &Txid) -> Result<Option<Transaction>, AppError> {
        unimplemented!("rates only")
    }
    async fn tx_block(&self, _: &Txid) -> Result<Option<(u64, BlockHash)>, AppError> {
        unimplemented!("rates only")
    }
    async fn merkle(&self, _: &Txid, _: &BlockHash) -> Result<(Vec<TxMerkleNode>, u32), AppError> {
        unimplemented!("rates only")
    }
    async fn header_at(&self, _: u64) -> Result<Header, AppError> {
        unimplemented!("rates only")
    }
    async fn header(&self, _: &BlockHash) -> Result<Header, AppError> {
        unimplemented!("rates only")
    }
    async fn outspend(&self, _: &OutPoint) -> Result<Option<Outspend>, AppError> {
        unimplemented!("rates only")
    }
    async fn utxos(&self, _: &Address) -> Result<Vec<SourceUtxo>, AppError> {
        unimplemented!("rates only")
    }
    async fn fee_rate(&self) -> Result<u64, AppError> {
        self.fee.map_err(|e| AppError::Other(e.into()))
    }
    async fn floor_rate(&self) -> Result<u64, AppError> {
        self.floor.map_err(|e| AppError::Other(e.into()))
    }
    async fn broadcast(&self, _: &str) -> Result<Txid, AppError> {
        unimplemented!("rates only")
    }
}

/// One source with an estimate is enough: the floors are not asked, and the
/// failing source does not stop the Commit.
#[tokio::test]
async fn an_estimate_from_any_source_sets_the_rate_and_the_floors_are_not_asked() {
    let srcs = vec![
        src(Err("down"), Err("floor must not be asked")),
        src(Ok(7), Err("floor must not be asked")),
    ];
    assert_eq!(
        btc_rate(&srcs).await.unwrap(),
        BtcRate {
            sat_per_vb: 7,
            fallback: false
        }
    );
}

/// No estimate anywhere: the highest floor any source gives, doubled and
/// marked, even when another source gives no floor either.
#[tokio::test]
async fn without_an_estimate_the_rate_is_the_highest_floor_doubled() {
    let srcs = vec![
        src(Err("no history"), Ok(3)),
        src(Err("no history"), Err("no floor")),
    ];
    assert_eq!(
        btc_rate(&srcs).await.unwrap(),
        BtcRate {
            sat_per_vb: 3 * FLOOR_RATE_FACTOR,
            fallback: true
        }
    );
}

/// Neither an estimate nor a floor: refused with every reason, the
/// estimate's and the floor's.
#[tokio::test]
async fn without_an_estimate_or_a_floor_nothing_is_signed() {
    let srcs = vec![src(Err("no history"), Err("no floor"))];
    let e = btc_rate(&srcs).await.unwrap_err().to_string();
    assert!(e.contains("nothing was signed"), "{e}");
    assert!(e.contains("no history") && e.contains("no floor"), "{e}");
}

/// The rate row is added only to a fallback rate, and only where the
/// window's rows are.
#[test]
fn the_rate_row_is_added_only_for_a_fallback_rate() {
    let rows = || serde_json::json!({ "rows": [{ "label": "Pay", "value": "1 BTC" }] });
    let estimate = BtcRate {
        sat_per_vb: 5,
        fallback: false,
    };
    assert_eq!(with_rate_note(rows(), estimate), rows());

    let floor = BtcRate {
        sat_per_vb: 4,
        fallback: true,
    };
    let noted = with_rate_note(rows(), floor);
    let list = noted["rows"].as_array().unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[1]["label"], "Bitcoin fee rate");
    assert_eq!(list[1]["value"], btc_rate_note(floor));

    // No rows to add to: left as it is.
    let bare = serde_json::json!({ "title": "x" });
    assert_eq!(with_rate_note(bare.clone(), floor), bare);
}

// ------------------------------------------------------------ HNS amounts

#[test]
fn an_hns_amount_is_positive_and_at_most_the_supply() {
    assert_eq!(parse_hns("1.5").unwrap(), 1_500_000);
    assert_eq!(parse_hns("2040000000").unwrap(), 2_040_000_000 * 1_000_000);
    for bad in ["0", "0.000000", "2040000000.000001", "abc", "1.1234567"] {
        let e = parse_hns(bad).unwrap_err().to_string();
        assert!(e.contains("is not an amount of HNS"), "{bad}: {e}");
    }
}

// ------------------------------------------------------------------ gates

fn app_with(conn: rusqlite::Connection) -> tauri::App<tauri::test::MockRuntime> {
    mock_builder()
        .manage(AppState {
            db: std::sync::Mutex::new(conn),
            signer: std::sync::Mutex::new(None),
            secure_prompts: std::sync::Mutex::new(HashMap::new()),
            hsd_children: std::sync::Mutex::new(HashMap::new()),
            hsd_starting: std::sync::Mutex::new(std::collections::HashSet::new()),
            node_rpc_alive: std::sync::atomic::AtomicBool::new(false),
            sync_status: std::sync::Arc::new(tokio::sync::Mutex::new(
                crate::commands::sync::SyncStatus::default(),
            )),
        })
        .build(mock_context(noop_assets()))
        .expect("mock app")
}

/// A regtest recovery-phrase wallet `p1`, active.
fn wallet_app() -> tauri::App<tauri::test::MockRuntime> {
    let (conn, _) = mnemonic_profile_db(Network::Regtest);
    crate::db::queries::set_active_profile(&conn, "p1").unwrap();
    app_with(conn)
}

#[test]
fn an_in_memory_database_has_no_path() {
    let app = wallet_app();
    assert_eq!(db_path(&app.state()).unwrap(), "");
    assert!(now() > fx::START - 200_000_000, "the clock reads seconds");
}

/// R17 at the command: a wallet whose node cannot send is refused with the
/// sentence that says why, before anything else is read.
#[test]
fn a_wallet_reading_an_explorer_cannot_trade() {
    let app = wallet_app();
    {
        let state = app.state::<AppState>();
        let db = state.db.lock().unwrap();
        set_profile_override(&db, "p1", "chain_source", "explorer");
    }
    let e = trading_ctx(&app.state()).err().unwrap().to_string();
    assert!(e.ends_with(NEEDS_NODE), "{e}");
}

#[test]
fn a_wallet_with_its_own_local_node_may_trade() {
    let app = wallet_app();
    let ctx = trading_ctx(&app.state()).expect("a local node passes the gates");
    assert_eq!(ctx.profile_id, "p1");
    assert_eq!(ctx.network, Network::Regtest);
}

/// The signer is asked only while the wallet is unlocked, and only for the
/// wallet it was unlocked for.
#[test]
fn signing_needs_this_wallets_unlocked_session() {
    let app = wallet_app();
    let state = app.state::<AppState>();
    let ctx = draft_ctx::load_ctx(&state).unwrap();

    let locked = with_signer(&state, &ctx, |_| Ok(())).unwrap_err();
    assert!(matches!(locked, AppError::WalletLocked), "{locked}");

    *state.signer.lock().unwrap() = Some(SignerSession::unlock(
        "another".into(),
        Network::Regtest,
        fx::master(""),
        60_000,
    ));
    assert!(with_signer(&state, &ctx, |_| Ok(())).is_err());

    *state.signer.lock().unwrap() = Some(SignerSession::unlock(
        "p1".into(),
        Network::Regtest,
        fx::master(""),
        60_000,
    ));
    let asked = with_signer(&state, &ctx, |s| Ok(s.wallet_profile_id().to_owned())).unwrap();
    assert_eq!(asked, "p1");
}

/// A Commit needs a Bitcoin source to read the lock with; with none set it
/// says where to add one.
#[test]
fn a_commit_without_a_bitcoin_source_says_where_to_add_one() {
    let app = wallet_app();
    let mut ctx = draft_ctx::load_ctx(&app.state()).unwrap();
    ctx.settings
        .insert(env::key(env::SOURCES_KEY, Network::Regtest), String::new());
    let e = built_sources(&ctx).err().unwrap().to_string();
    assert!(e.contains("add one in Exchange settings"), "{e}");

    ctx.settings.insert(
        env::key(env::SOURCES_KEY, Network::Regtest),
        "bitcoind+http://127.0.0.1:18443".into(),
    );
    assert_eq!(built_sources(&ctx).unwrap().len(), 1);
}

// ------------------------------------------------------------ announcement

/// A store trade over the fixture's terms, on `role`'s side.
fn trade_as(role: Role) -> (Trade, crate::noncustodial::exchange::terms::Terms) {
    let terms = fx::terms_at(fx::START);
    let key = relay_msg::new_relay_key();
    let offer = Offer {
        version: relay_msg::MSG_VERSION,
        network: "regtest".into(),
        side: Side::Sell,
        price_msat_per_hns: fx::PRICE,
        min_hns: fx::HNS_AMOUNT,
        max_hns: fx::HNS_AMOUNT,
        maker_relay_pubkey: relay_msg::relay_pubkey_hex(&key),
        created_at: fx::START,
        expires_at: fx::START + 3600,
        nonce: relay_msg::random_hex16(),
    }
    .sign(&key)
    .unwrap();
    let t = Trade {
        profile_id: "p1".into(),
        trade_id: "ab".repeat(16),
        network: "regtest".into(),
        role,
        maker: false,
        offer,
        trade_index: 0,
        relay_key: relay_msg::new_relay_key(),
        counterparty_key: None,
        hns_amount: fx::HNS_AMOUNT,
        btc_sats: 100_000,
        price_msat: fx::PRICE,
        terms: Some(terms.clone()),
        holdings: None,
        status: None,
        declined: None,
        last_error: None,
        watchtower: "none".into(),
        hns_lock: None,
        request: None,
        secret_nonce: None,
        terminal_at: None,
        finished: false,
        version: 0,
        created_at: fx::START,
        updated_at: fx::START,
    };
    (t, terms)
}

fn ctx_with(settings: HashMap<String, String>) -> Ctx {
    let master = fx::master("");
    let account = master
        .derive_path(&[
            crate::noncustodial::hd::HARDENED_OFFSET + 44,
            crate::noncustodial::hd::HARDENED_OFFSET + Network::Regtest.coin_type(),
            crate::noncustodial::hd::HARDENED_OFFSET,
        ])
        .unwrap();
    Ctx {
        profile_id: "p1".into(),
        profile_kind: "mnemonic_hot".into(),
        network: Network::Regtest,
        account: 0,
        account_xpub: crate::noncustodial::hd::ExtendedPubKey::from_priv(&account),
        change_address: String::new(),
        funding: Vec::new(),
        node: NodeRpcClient::from_settings(&settings),
        settings,
    }
}

fn lock_body(terms: &crate::noncustodial::exchange::terms::Terms) -> Body {
    Body::BtcLocked(LockAnnouncement {
        terms_id: terms.id(),
        txid: "11".repeat(32),
        vout: 0,
    })
}

/// With no meeting point there is nobody to tell: nothing is sent and the
/// Commit goes on.
#[tokio::test]
async fn with_no_meeting_point_the_lock_is_not_announced() {
    let (t, terms) = trade_as(Role::Buyer);
    announce(&ctx_with(HashMap::new()), &t, &terms, lock_body(&terms)).await;
}

/// The lock goes to the other side: the Buyer tells the Seller's relay key,
/// the Seller the Buyer's; a relay that refuses changes nothing.
#[tokio::test]
async fn the_lock_is_announced_to_the_other_side() {
    for (role, status) in [(Role::Buyer, 200), (Role::Seller, 500)] {
        let (t, terms) = trade_as(role);
        let to = match role {
            Role::Buyer => terms.seller_relay_pubkey.clone(),
            Role::Seller => terms.buyer_relay_pubkey.clone(),
        };
        let mut relay = mockito::Server::new_async().await;
        let sent = relay
            .mock("POST", "/v1/messages")
            .match_body(mockito::Matcher::AllOf(vec![
                mockito::Matcher::Regex(to.clone()),
                mockito::Matcher::Regex(t.trade_id.clone()),
            ]))
            .with_status(status)
            .with_body("{}")
            .expect_at_least(1)
            .create_async()
            .await;
        let settings = HashMap::from([(env::key(env::RELAY_KEY, Network::Regtest), relay.url())]);
        announce(&ctx_with(settings), &t, &terms, lock_body(&terms)).await;
        sent.assert_async().await;
    }
}

// ------------------------------------------------------- the Commit's gates

/// A source with an empty wallet and a fee estimate: enough for the Buyer's
/// Commit to read its coins and its rate, nothing more.
struct EmptyWallet;

#[async_trait::async_trait]
impl BtcSource for EmptyWallet {
    fn label(&self) -> String {
        "empty".into()
    }
    async fn tip(&self) -> Result<(u64, u64), AppError> {
        unimplemented!("coins and rates only")
    }
    async fn raw_tx(&self, _: &Txid) -> Result<Option<Transaction>, AppError> {
        unimplemented!("coins and rates only")
    }
    async fn tx_block(&self, _: &Txid) -> Result<Option<(u64, BlockHash)>, AppError> {
        unimplemented!("coins and rates only")
    }
    async fn merkle(&self, _: &Txid, _: &BlockHash) -> Result<(Vec<TxMerkleNode>, u32), AppError> {
        unimplemented!("coins and rates only")
    }
    async fn header_at(&self, _: u64) -> Result<Header, AppError> {
        unimplemented!("coins and rates only")
    }
    async fn header(&self, _: &BlockHash) -> Result<Header, AppError> {
        unimplemented!("coins and rates only")
    }
    async fn outspend(&self, _: &OutPoint) -> Result<Option<Outspend>, AppError> {
        unimplemented!("coins and rates only")
    }
    async fn utxos(&self, _: &Address) -> Result<Vec<SourceUtxo>, AppError> {
        Ok(Vec::new())
    }
    async fn fee_rate(&self) -> Result<u64, AppError> {
        Ok(2)
    }
    async fn floor_rate(&self) -> Result<u64, AppError> {
        Ok(1)
    }
    async fn broadcast(&self, _: &str) -> Result<Txid, AppError> {
        unimplemented!("nothing is sent before the gates")
    }
}

/// `p1`'s exchange account, with the fixture Buyer's Bitcoin keys.
fn exchange_account(app: &tauri::App<tauri::test::MockRuntime>) -> store::Account {
    let m = fx::buyer_master();
    let acct = store::Account {
        profile_id: "p1".into(),
        network: "regtest".into(),
        btc_xpub: btc_account::account_xpub(&m, Network::Regtest, 0).unwrap(),
        swap_xpub: crate::noncustodial::exchange::keys::branch_xpub(&m, Network::Regtest, 0)
            .unwrap(),
        account: 0,
        next_trade_index: 0,
        next_btc_receive: 0,
        next_btc_change: 0,
    };
    let state = app.state::<AppState>();
    store::insert_account(&state.db.lock().unwrap(), &acct, fx::START).unwrap();
    acct
}

fn err_of(r: Result<TradeRow, AppError>) -> String {
    match r {
        Ok(_) => panic!("the Commit is refused"),
        Err(e) => e.to_string(),
    }
}

/// The Buyer's Commit after its funding deadline is refused before a source
/// is asked or a key is touched.
#[tokio::test]
async fn a_buyer_commit_after_the_funding_deadline_reads_nothing() {
    let app = wallet_app();
    let state = app.state::<AppState>();
    let ctx = draft_ctx::load_ctx(&state).unwrap();
    let acct = exchange_account(&app);
    let (mut t, _) = trade_as(Role::Buyer);
    let mut terms = fx::terms_at(now());
    terms.buyer_fund_deadline = now() - 1;
    t.terms = Some(terms.clone());
    let e = err_of(
        buyer_commit(
            app.handle(),
            &state,
            &ctx,
            t,
            terms,
            &acct,
            &[],
            &fx::policy(),
        )
        .await,
    );
    assert_eq!(
        e,
        "Invalid input: the time to lock BTC for this trade is over"
    );
}

/// In time, the Buyer's Commit first needs a Bitcoin source for its coins.
#[tokio::test]
async fn a_buyer_commit_in_time_needs_a_bitcoin_source() {
    let app = wallet_app();
    let state = app.state::<AppState>();
    let ctx = draft_ctx::load_ctx(&state).unwrap();
    let acct = exchange_account(&app);
    let (mut t, _) = trade_as(Role::Buyer);
    let terms = fx::terms_at(now());
    t.terms = Some(terms.clone());
    let e = err_of(
        buyer_commit(
            app.handle(),
            &state,
            &ctx,
            t,
            terms,
            &acct,
            &[],
            &fx::policy(),
        )
        .await,
    );
    assert!(e.contains("no Bitcoin source is set"), "{e}");
}

/// A Buyer's trade without its secret nonce is refused before anything is
/// signed or shown, after the addresses it would pay to were reserved.
#[tokio::test]
async fn a_buyer_commit_without_a_secret_nonce_signs_nothing() {
    let app = wallet_app();
    let state = app.state::<AppState>();
    let ctx = draft_ctx::load_ctx(&state).unwrap();
    let acct = exchange_account(&app);
    let (mut t, _) = trade_as(Role::Buyer);
    let terms = fx::terms_at(now());
    t.terms = Some(terms.clone());
    t.secret_nonce = None;
    let srcs: Vec<Box<dyn BtcSource>> = vec![Box::new(EmptyWallet)];
    let e = err_of(
        buyer_commit(
            app.handle(),
            &state,
            &ctx,
            t,
            terms,
            &acct,
            &srcs,
            &fx::policy(),
        )
        .await,
    );
    assert!(e.ends_with("this trade has no secret nonce"), "{e}");
    let after = store::account(&state.db.lock().unwrap(), "p1")
        .unwrap()
        .unwrap();
    assert_eq!((after.next_btc_receive, after.next_btc_change), (1, 1));
}

/// The Seller's Commit needs the agreed holdings and the Buyer's BTC lock
/// before any chain is read.
#[tokio::test]
async fn a_seller_commit_needs_agreed_holdings_and_the_buyers_lock() {
    let app = wallet_app();
    let state = app.state::<AppState>();
    let ctx = draft_ctx::load_ctx(&state).unwrap();
    let (t, terms) = trade_as(Role::Seller);
    let e = err_of(
        seller_commit(
            app.handle(),
            &state,
            &ctx,
            t.clone(),
            terms.clone(),
            &[],
            &fx::policy(),
        )
        .await,
    );
    assert_eq!(e, "Invalid input: the terms are not agreed yet");

    let mut t = t;
    t.holdings = Some(crate::exchange_io::job::uncommitted(Role::Seller, &terms));
    let e = err_of(seller_commit(app.handle(), &state, &ctx, t, terms, &[], &fx::policy()).await);
    assert_eq!(e, "Invalid input: the buyer's BTC is not locked yet");
}

// --- A gate's refusal is its sentence (QA 2026-12-09, Q4) ---

#[test]
fn a_gate_refusal_reads_as_its_sentence_alone() {
    // The gates refuse with a sentence written for the user; "Invalid input:"
    // before it said the user had typed something wrong.
    let r = crate::exchange_io::env::NEEDS_LIGHT_EXPLORER_SILENT;
    assert_eq!(crate::commands::exchange::gate_refused(r).to_string(), r);
}

#[test]
fn every_gate_of_the_exchange_commands_refuses_through_gate_refused() {
    const SOURCE: &str = include_str!("../commands/exchange.rs");
    assert!(
        !SOURCE.contains("InvalidInput(r.into())"),
        "a gate's sentence goes through gate_refused, not AppError::InvalidInput"
    );
}
