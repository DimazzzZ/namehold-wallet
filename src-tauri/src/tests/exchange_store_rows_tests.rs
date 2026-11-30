//! The exchange's rows (`exchange_io/store.rs`) one by one: the account and
//! its indexes, offers of both sides, the Buyer-maker's hash pool, and rows
//! the code refuses to read back because a value in them cannot be what it
//! wrote.

use rusqlite::Connection;

use super::exchange_fixture as fx;
use crate::exchange_io::store::{self, Account, OwnOffer, Trade};
use crate::noncustodial::exchange::btc_account;
use crate::noncustodial::exchange::engine::Role;
use crate::noncustodial::exchange::keys;
use crate::noncustodial::exchange::relay_msg::{self, Offer, Side, SignedOffer};

const P: &str = "p";

fn conn() -> Connection {
    let c = Connection::open_in_memory().unwrap();
    crate::db::migrations::run(&c).unwrap();
    c
}

fn account() -> Account {
    let m = fx::buyer_master();
    Account {
        profile_id: P.into(),
        network: "regtest".into(),
        btc_xpub: btc_account::account_xpub(&m, fx::NET, 0).unwrap(),
        swap_xpub: keys::branch_xpub(&m, fx::NET, 0).unwrap(),
        account: 0,
        next_trade_index: 0,
        next_btc_receive: 0,
        next_btc_change: 0,
    }
}

fn with_account() -> Connection {
    let c = conn();
    store::insert_account(&c, &account(), fx::START).unwrap();
    c
}

fn set(c: &Connection, sql: &str) {
    assert_eq!(c.execute(sql, []).unwrap(), 1, "{sql}");
}

fn err_text(r: Result<impl std::fmt::Debug, crate::error::AppError>) -> String {
    r.unwrap_err().to_string()
}

// ----------------------------------------------------------------- account

#[test]
fn an_account_reads_back_as_written_and_an_unknown_one_is_none() {
    let c = with_account();
    let a = store::account(&c, P).unwrap().unwrap();
    let want = account();
    assert_eq!(
        store::xpub_hex(&a.btc_xpub),
        store::xpub_hex(&want.btc_xpub)
    );
    assert_eq!(
        store::xpub_hex(&a.swap_xpub),
        store::xpub_hex(&want.swap_xpub)
    );
    assert_eq!((a.network.as_str(), a.account), ("regtest", 0));
    assert!(store::account(&c, "nobody").unwrap().is_none());

    // A second insert for the profile keeps the first.
    let mut other = account();
    other.network = "main".into();
    store::insert_account(&c, &other, fx::START + 1).unwrap();
    assert_eq!(store::account(&c, P).unwrap().unwrap().network, "regtest");
}

#[test]
fn an_account_with_a_broken_key_or_a_negative_index_is_refused() {
    for (sql, why) in [
        (
            "UPDATE exchange_accounts SET btc_xpub_hex = 'zz'",
            "xpub hex",
        ),
        (
            "UPDATE exchange_accounts SET swap_xpub_hex = 'abcd'",
            "xpub length",
        ),
        ("UPDATE exchange_accounts SET account = -1", "account"),
        (
            "UPDATE exchange_accounts SET next_btc_change = 4294967296",
            "change index",
        ),
    ] {
        let c = with_account();
        set(&c, sql);
        let e = err_text(store::account(&c, P));
        assert_eq!(e, format!("corrupted exchange row: {why}"), "{sql}");
    }
}

#[test]
fn trade_indexes_are_handed_out_in_blocks_and_run_out_below_hardened() {
    let c = with_account();
    assert_eq!(store::take_trade_indexes(&c, P, 3).unwrap(), 0);
    assert_eq!(store::take_trade_indexes(&c, P, 1).unwrap(), 3);
    assert_eq!(store::account(&c, P).unwrap().unwrap().next_trade_index, 4);

    // The last index below the hardened range is handed out; none after it.
    let last = crate::noncustodial::hd::HARDENED_OFFSET - 1;
    set(
        &c,
        &format!(
            "UPDATE exchange_accounts SET next_trade_index = {}",
            last - 1
        ),
    );
    assert_eq!(store::take_trade_indexes(&c, P, 1).unwrap(), last - 1);
    let e = err_text(store::take_trade_indexes(&c, P, 1));
    assert!(e.contains("no trade index left"), "{e}");
    // Nothing was handed out by the refusal.
    assert_eq!(
        store::account(&c, P).unwrap().unwrap().next_trade_index,
        last
    );
}

/// An index is taken from an account that exists, never made up for one
/// that does not.
#[test]
fn indexes_of_a_profile_without_an_account_are_an_error() {
    let c = conn();
    assert!(matches!(
        store::take_trade_indexes(&c, P, 1),
        Err(crate::error::AppError::Db(_))
    ));
    assert!(matches!(
        store::take_btc_index(&c, P, 0),
        Err(crate::error::AppError::Db(_))
    ));
}

#[test]
fn btc_indexes_count_up_per_branch() {
    let c = with_account();
    assert_eq!(store::take_btc_index(&c, P, 0).unwrap(), 0);
    assert_eq!(store::take_btc_index(&c, P, 0).unwrap(), 1);
    assert_eq!(store::take_btc_index(&c, P, 1).unwrap(), 0);
    let a = store::account(&c, P).unwrap().unwrap();
    assert_eq!((a.next_btc_receive, a.next_btc_change), (2, 1));
}

#[test]
fn a_negative_btc_index_is_refused() {
    let c = with_account();
    set(&c, "UPDATE exchange_accounts SET next_btc_receive = -1");
    let e = err_text(store::take_btc_index(&c, P, 0));
    assert_eq!(e, "corrupted exchange row: btc index");
}

// ------------------------------------------------------------------ offers

fn own_offer(side: Side, total: Option<u64>) -> OwnOffer {
    let k = relay_msg::new_relay_key();
    let signed: SignedOffer = Offer {
        version: relay_msg::MSG_VERSION,
        network: "regtest".into(),
        side,
        price_msat_per_hns: fx::PRICE,
        min_hns: 1,
        max_hns: 10,
        maker_relay_pubkey: relay_msg::relay_pubkey_hex(&k),
        created_at: fx::START,
        expires_at: fx::START + 99,
        nonce: relay_msg::random_hex16(),
    }
    .sign(&k)
    .unwrap();
    OwnOffer {
        id: signed.offer.id(),
        network: "regtest".into(),
        side,
        signed,
        relay_key: k,
        live: true,
        last_published_at: None,
        last_error: None,
        total_hns: total,
    }
}

#[test]
fn offers_of_both_sides_read_back_newest_first() {
    let c = conn();
    let (sell, buy) = (own_offer(Side::Sell, None), own_offer(Side::Buy, Some(7)));
    store::insert_offer(&c, P, &sell, fx::START).unwrap();
    store::insert_offer(&c, P, &buy, fx::START + 1).unwrap();
    let got = store::offers(&c, P).unwrap();
    assert_eq!(got.len(), 2);
    assert_eq!(
        (got[0].id.as_str(), got[0].side),
        (buy.id.as_str(), Side::Buy)
    );
    assert_eq!(got[0].total_hns, Some(7));
    assert_eq!(got[0].signed, buy.signed);
    assert_eq!(got[0].relay_key, buy.relay_key);
    assert_eq!((got[1].side, got[1].total_hns), (Side::Sell, None));
    assert!(got.iter().all(|o| o.live));
    assert!(store::offers(&c, "nobody").unwrap().is_empty());
}

#[test]
fn a_publish_error_keeps_the_last_good_time_and_a_success_clears_it() {
    let c = conn();
    let o = own_offer(Side::Sell, None);
    store::insert_offer(&c, P, &o, fx::START).unwrap();
    store::set_offer_published(&c, &o.id, fx::START + 5, None).unwrap();
    store::set_offer_published(&c, &o.id, fx::START + 9, Some("relay down")).unwrap();
    let got = &store::offers(&c, P).unwrap()[0];
    assert_eq!(got.last_published_at, Some(fx::START + 5));
    assert_eq!(got.last_error.as_deref(), Some("relay down"));

    store::set_offer_published(&c, &o.id, fx::START + 12, None).unwrap();
    let got = &store::offers(&c, P).unwrap()[0];
    assert_eq!(got.last_published_at, Some(fx::START + 12));
    assert_eq!(got.last_error, None);
}

#[test]
fn only_the_owner_withdraws_an_offer() {
    let c = conn();
    let o = own_offer(Side::Sell, None);
    store::insert_offer(&c, P, &o, fx::START).unwrap();
    assert!(!store::withdraw_offer(&c, "other", &o.id).unwrap());
    assert!(store::offers(&c, P).unwrap()[0].live);
    assert!(store::withdraw_offer(&c, P, &o.id).unwrap());
    assert!(!store::offers(&c, P).unwrap()[0].live);
}

#[test]
fn an_offer_row_with_a_broken_key_or_json_is_refused() {
    for (sql, why) in [
        ("UPDATE exchange_offers SET relay_key_hex = 'zz'", "relay key"),
        (
            "UPDATE exchange_offers SET relay_key_hex = '0000000000000000000000000000000000000000000000000000000000000000'",
            "relay key",
        ),
        ("UPDATE exchange_offers SET signed_json = '{}'", "offer json"),
    ] {
        let c = conn();
        store::insert_offer(&c, P, &own_offer(Side::Sell, None), fx::START).unwrap();
        set(&c, sql);
        let e = err_text(store::offers(&c, P));
        assert_eq!(e, format!("corrupted exchange row: {why}"), "{sql}");
    }
}

// --------------------------------------------------------------- hash pool

fn h(n: u8) -> [u8; 32] {
    [n; 32]
}

#[test]
fn pooled_hashes_are_taken_lowest_index_first_once_each() {
    let c = conn();
    store::insert_hashes(&c, P, &[(4, h(4), h(40)), (2, h(2), h(20))]).unwrap();
    // Inserting an index again keeps the first hash.
    store::insert_hashes(&c, P, &[(2, h(9), h(90))]).unwrap();
    assert_eq!(store::take_hash(&c, P).unwrap(), Some((2, h(2), h(20))));
    assert_eq!(store::take_hash(&c, P).unwrap(), Some((4, h(4), h(40))));
    assert_eq!(store::take_hash(&c, P).unwrap(), None);
    // Another profile's pool is its own.
    store::insert_hashes(&c, "q", &[(0, h(1), h(1))]).unwrap();
    assert_eq!(store::take_hash(&c, P).unwrap(), None);
    assert_eq!(store::take_hash(&c, "q").unwrap(), Some((0, h(1), h(1))));
}

#[test]
fn a_pooled_hash_with_broken_hex_or_index_is_refused() {
    for (sql, why) in [
        (
            "UPDATE exchange_hash_pool SET hash_hex = 'zz'",
            "pooled hash",
        ),
        (
            "UPDATE exchange_hash_pool SET nonce_hex = 'ab'",
            "pooled nonce",
        ),
        (
            "UPDATE exchange_hash_pool SET trade_index = -1",
            "pool index",
        ),
    ] {
        let c = conn();
        store::insert_hashes(&c, P, &[(0, h(1), h(2))]).unwrap();
        set(&c, sql);
        let e = err_text(store::take_hash(&c, P));
        assert_eq!(e, format!("corrupted exchange row: {why}"), "{sql}");
    }
}

// ------------------------------------------------------------------ trades

fn trade() -> Trade {
    let f = fx::trade();
    let o = own_offer(Side::Sell, None);
    Trade {
        profile_id: P.into(),
        trade_id: "ab".repeat(16),
        network: "regtest".into(),
        role: Role::Seller,
        maker: true,
        offer: o.signed,
        trade_index: 3,
        relay_key: o.relay_key,
        counterparty_key: None,
        hns_amount: fx::HNS_AMOUNT,
        btc_sats: 100_000,
        price_msat: fx::PRICE,
        terms: Some(f.terms.clone()),
        holdings: None,
        status: None,
        declined: None,
        last_error: None,
        watchtower: "none".into(),
        hns_lock: Some(("cd".repeat(32), 1)),
        request: None,
        secret_nonce: None,
        terminal_at: None,
        finished: false,
        version: 0,
        created_at: fx::START,
        updated_at: fx::START,
    }
}

fn stored_trade() -> (Connection, Trade) {
    let c = conn();
    let mut t = trade();
    store::insert_trade(&c, &t).unwrap();
    assert!(store::update_trade(&c, &mut t, fx::START).unwrap());
    (c, t)
}

#[test]
fn a_sellers_trade_reads_back_with_its_lock_and_without_a_nonce() {
    let (c, t) = stored_trade();
    let got = store::trade(&c, P, &t.trade_id).unwrap().unwrap();
    assert_eq!(got.role, Role::Seller);
    assert!(got.maker);
    assert_eq!(got.hns_lock, Some(("cd".repeat(32), 1)));
    assert_eq!(got.secret_nonce, None);
    assert_eq!(got.terms.unwrap().id(), t.terms.unwrap().id());
    assert!(store::trade(&c, P, "nope").unwrap().is_none());
    assert_eq!(store::trades(&c, P).unwrap().len(), 1);
}

#[test]
fn a_trade_row_with_a_value_it_could_not_have_written_is_refused() {
    for (sql, why) in [
        ("UPDATE exchange_trades SET hns_lock_vout = -1", "vout"),
        ("UPDATE exchange_trades SET trade_index = -1", "trade index"),
        ("UPDATE exchange_trades SET relay_key_hex = 'zz'", "relay key"),
        (
            "UPDATE exchange_trades SET relay_key_hex = '0000000000000000000000000000000000000000000000000000000000000000'",
            "relay key",
        ),
        ("UPDATE exchange_trades SET offer_json = '{}'", "offer json"),
        ("UPDATE exchange_trades SET terms_json = '{}'", "terms json"),
        (
            "UPDATE exchange_trades SET holdings_json = '{}'",
            "holdings json",
        ),
        (
            "UPDATE exchange_trades SET status_json = '{}'",
            "status json",
        ),
        (
            "UPDATE exchange_trades SET request_json = '{}'",
            "request json",
        ),
        (
            "UPDATE exchange_trades SET secret_nonce_hex = 'abcd'",
            "secret nonce",
        ),
    ] {
        let (c, t) = stored_trade();
        set(&c, sql);
        let e = err_text(store::trade(&c, P, &t.trade_id));
        assert_eq!(e, format!("corrupted exchange row: {why}"), "{sql}");
        let e = err_text(store::trades(&c, P));
        assert_eq!(e, format!("corrupted exchange row: {why}"), "{sql}");
    }
}

// ------------------------------------------------------------------- inbox

#[test]
fn an_inbox_cursor_is_kept_per_relay_key_and_can_be_cleared() {
    let c = conn();
    assert_eq!(store::inbox_cursor(&c, "02aa").unwrap(), None);
    store::set_inbox_cursor(&c, P, "02aa", Some("7")).unwrap();
    store::set_inbox_cursor(&c, P, "02bb", Some("nostr:1")).unwrap();
    store::set_inbox_cursor(&c, P, "02aa", Some("9")).unwrap();
    assert_eq!(
        store::inbox_cursor(&c, "02aa").unwrap().as_deref(),
        Some("9")
    );
    assert_eq!(
        store::inbox_cursor(&c, "02bb").unwrap().as_deref(),
        Some("nostr:1")
    );
    store::set_inbox_cursor(&c, P, "02aa", None).unwrap();
    assert_eq!(store::inbox_cursor(&c, "02aa").unwrap(), None);
}
