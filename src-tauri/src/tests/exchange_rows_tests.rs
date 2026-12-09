//! What the exchange commands hand the page: the Bitcoin network's name, the
//! overview of a wallet that may trade, the secure window's settings rows,
//! the limits sentence and a trade's locks.

use std::collections::HashMap;

use tauri::test::{mock_builder, mock_context, noop_assets};
use tauri::Manager;

use super::command_helpers::mnemonic_profile_db;
use super::exchange_fixture as fx;
use crate::commands::exchange::{
    btc_network_name, check_trade_worth, overview_from, overview_of, settings_rows, trade_row, View,
};
use crate::exchange_io::env::Config;
use crate::exchange_io::store::Trade;
use crate::noncustodial::exchange::engine::{Role, Status};
use crate::noncustodial::exchange::relay_msg::{self, Offer, Side};
use crate::noncustodial::network::Network;
use crate::AppState;

#[test]
fn every_network_names_its_bitcoin_network() {
    assert_eq!(btc_network_name(Network::Main), "bitcoin");
    assert_eq!(btc_network_name(Network::Testnet), "testnet");
    assert_eq!(btc_network_name(Network::Regtest), "regtest");
}

/// The overview after an Enable or a settings change is built from the
/// signing context and says the same as the page's own read of the profile.
#[test]
fn the_overview_from_a_signing_context_matches_the_profiles_view() {
    let (conn, _) = mnemonic_profile_db(Network::Regtest);
    crate::db::queries::set_active_profile(&conn, "p1").unwrap();
    let app = mock_builder()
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
        .expect("mock app");
    let state = app.state::<AppState>();
    let ctx = crate::commands::draft_ctx::load_ctx(&state).unwrap();
    let db = state.db.lock().unwrap();

    let from_ctx = overview_from(&db, &ctx).unwrap();
    let from_view = overview_of(&db, &View::load(&db).unwrap()).unwrap();
    assert_eq!(
        serde_json::to_value(&from_ctx).unwrap(),
        serde_json::to_value(&from_view).unwrap()
    );
    assert!(from_ctx.available, "{from_ctx:?}");
    assert!(!from_ctx.enabled);
    assert_eq!(from_ctx.btc_network, "regtest");
}

fn cfg() -> Config {
    Config {
        relay_url: String::new(),
        watchtower_url: String::new(),
        btc_sources: Vec::new(),
        bitcoind_auth: None,
        nostr_relays: Vec::new(),
    }
}

fn shown(rows: &[serde_json::Value]) -> Vec<(String, String)> {
    rows.iter()
        .map(|r| {
            (
                r["label"].as_str().unwrap().to_owned(),
                r["value"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

#[test]
fn a_changed_watchtower_and_sources_each_get_a_row_with_none_for_empty() {
    let old = cfg();
    let new = Config {
        watchtower_url: "https://tower.example".into(),
        btc_sources: vec![
            "https://a.example/api".into(),
            "https://b.example/api".into(),
        ],
        ..cfg()
    };
    assert_eq!(
        shown(&settings_rows(&old, &new)),
        vec![
            (
                "Watchtower".to_owned(),
                "none → https://tower.example".to_owned()
            ),
            (
                "Bitcoin sources".to_owned(),
                "none → https://a.example/api, https://b.example/api".to_owned()
            ),
        ]
    );
    assert_eq!(
        shown(&settings_rows(&new, &old)),
        vec![
            (
                "Watchtower".to_owned(),
                "https://tower.example → none".to_owned()
            ),
            (
                "Bitcoin sources".to_owned(),
                "https://a.example/api, https://b.example/api → none".to_owned()
            ),
        ]
    );
    assert!(settings_rows(&new, &new).is_empty());
}

/// The bitcoind login: cleared says so; the same login again, an empty one
/// where none was, or none given (kept as it is) add no row.
#[test]
fn the_bitcoind_login_is_cleared_or_left_without_a_row() {
    let set = Config {
        bitcoind_auth: Some("u:p".into()),
        ..cfg()
    };
    let cleared = Config {
        bitcoind_auth: Some(String::new()),
        ..cfg()
    };
    assert_eq!(
        shown(&settings_rows(&set, &cleared)),
        vec![("bitcoind login".to_owned(), "cleared".to_owned())]
    );
    assert!(settings_rows(&set, &set).is_empty());
    assert!(settings_rows(&cfg(), &cleared).is_empty());
    assert!(settings_rows(&set, &cfg()).is_empty());
}

#[test]
fn nostr_relays_set_back_to_the_defaults_say_so() {
    let set = Config {
        nostr_relays: vec!["wss://a.example".into(), "wss://b.example".into()],
        ..cfg()
    };
    assert_eq!(
        shown(&settings_rows(&set, &cfg())),
        vec![(
            "Nostr relays".to_owned(),
            "wss://a.example, wss://b.example → the defaults".to_owned()
        )]
    );
}

/// Limits of whole bitcoins read without a fraction ("1 BTC", not "1.").
#[test]
fn whole_bitcoin_limits_read_without_a_fraction() {
    let p = crate::noncustodial::exchange::policy::Policy {
        min_btc_sats: 100_000_000,
        max_btc_sats: 250_000_000,
        ..crate::exchange_io::env::policy(Network::Main)
    };
    let e = check_trade_worth(1_000, 1_000, &p).unwrap_err().to_string();
    assert!(
        e.ends_with("each trade must be worth 100,000,000 to 250,000,000 sats (1 to 2.5 BTC)"),
        "{e}"
    );
    let e = check_trade_worth(100_000_000, 300_000_000, &p)
        .unwrap_err()
        .to_string();
    assert!(e.contains("worth 300,000,000 sats;"), "{e}");
}

fn trade_with_locks() -> Trade {
    let fixture = fx::trade();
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
    let lock = fixture.hns_lock();
    Trade {
        profile_id: "p1".into(),
        trade_id: "cd".repeat(16),
        network: "regtest".into(),
        role: Role::Buyer,
        maker: false,
        offer,
        trade_index: 0,
        relay_key: relay_msg::new_relay_key(),
        counterparty_key: None,
        hns_amount: fx::HNS_AMOUNT,
        btc_sats: 100_000,
        price_msat: fx::PRICE,
        terms: Some(fixture.terms.clone()),
        holdings: Some(fixture.buyer()),
        status: Some(Status::AwaitingBtcLock {
            confirmations: 0,
            needed: 1,
        }),
        declined: None,
        last_error: None,
        watchtower: "none".into(),
        hns_lock: Some((lock.txid.clone(), lock.vout)),
        request: None,
        secret_nonce: Some(fx::NONCE),
        terminal_at: None,
        finished: false,
        version: 0,
        created_at: fx::START,
        updated_at: fx::START,
    }
}

/// A committed trade's card names both locks: the HNS lock as stored and
/// the BTC lock from the Buyer's holdings.
#[test]
fn a_committed_trades_row_names_both_locks() {
    let t = trade_with_locks();
    let btc = t.holdings.as_ref().unwrap().btc_lock.clone().unwrap();
    let row = serde_json::to_value(trade_row(&t)).unwrap();
    assert_eq!(row["hnsLock"]["txid"], t.hns_lock.as_ref().unwrap().0);
    assert_eq!(row["hnsLock"]["vout"], t.hns_lock.as_ref().unwrap().1);
    assert_eq!(row["btcLock"]["txid"], btc.txid);
    assert_eq!(row["btcLock"]["vout"], btc.vout);
    assert_eq!(row["negotiating"], false);
}

/// R12: the Commit window of a light-mode trade says what the explorer is
/// for, for this party; a full node's Commit has no such row.
#[test]
fn a_light_mode_commit_says_what_the_explorer_is_for() {
    use crate::noncustodial::exchange::review::{
        with_light_mode_row, LIGHT_MODE_BUYER, LIGHT_MODE_LABEL, LIGHT_MODE_SELLER,
    };
    let rows = || serde_json::json!({ "rows": [{ "label": "Trade", "value": "t" }] });
    let last = |v: serde_json::Value| v["rows"].as_array().unwrap().last().unwrap().clone();
    let buyer = last(with_light_mode_row(rows(), Role::Buyer, true));
    assert_eq!(buyer["label"], LIGHT_MODE_LABEL);
    assert_eq!(buyer["value"], LIGHT_MODE_BUYER);
    assert!(LIGHT_MODE_BUYER.contains("explorer") && LIGHT_MODE_BUYER.contains("same block"));
    let seller = last(with_light_mode_row(rows(), Role::Seller, true));
    assert_eq!(seller["value"], LIGHT_MODE_SELLER);
    assert!(LIGHT_MODE_SELLER.contains("has not received"));
    assert_eq!(with_light_mode_row(rows(), Role::Buyer, false), rows());
}
