//! The counterparty's messages after a take (`job::on_accept`,
//! `on_btc_locked`, `on_hns_locked`, `on_decline`): each is kept only from
//! the right key, for the right trade and terms, in the right order, and a
//! refused one changes nothing.

use rusqlite::Connection;
use secp256k1::SecretKey;

use super::exchange_fixture as fx;
use super::exchange_job_harness::{self as hx, Point, P};
use crate::exchange_io::job::tick;
use crate::exchange_io::meeting::MeetingPoint;
use crate::exchange_io::store::{self, Trade};
use crate::noncustodial::exchange::engine::{LockRef, Role, Status};
use crate::noncustodial::exchange::relay_msg::{
    self, Body, Envelope, LockAnnouncement, Side, TakeRequest,
};
use crate::noncustodial::exchange::terms::Terms;

async fn read(c: &Connection, msgs: Vec<Envelope>) {
    let point = Point::with(msgs);
    tick(&hx::ctx(
        c,
        Some(&point as &dyn MeetingPoint),
        fx::START + 30,
    ))
    .await;
}

// ------------------------------------------------------------ the answer

/// A taker's trade waiting for the maker's terms, and terms that are
/// exactly its request.
struct Waiting {
    maker: SecretKey,
    trade: Trade,
    terms: Terms,
}

fn waiting(role: Role, n: u8) -> Waiting {
    let maker = relay_msg::new_relay_key();
    let me = relay_msg::new_relay_key();
    let side = match role {
        Role::Buyer => Side::Sell,
        Role::Seller => Side::Buy,
    };
    let mut o = hx::offer(side);
    o.signed = relay_msg::Offer {
        maker_relay_pubkey: relay_msg::relay_pubkey_hex(&maker),
        ..o.signed.offer.clone()
    }
    .sign(&maker)
    .unwrap();
    let id = hx::trade_id(n);
    let terms = match role {
        Role::Buyer => hx::terms_with(&maker, &me, &o.signed.offer.id(), &id),
        Role::Seller => hx::terms_with(&me, &maker, &o.signed.offer.id(), &id),
    };
    let request = match role {
        Role::Buyer => TakeRequest {
            hns_amount: terms.hns_amount,
            hns_pubkey: terms.buyer_hns_claim_pubkey.clone(),
            btc_pubkey: terms.buyer_btc_refund_pubkey.clone(),
            hash: Some(terms.hash.clone()),
            start: fx::START,
        },
        Role::Seller => TakeRequest {
            hns_amount: terms.hns_amount,
            hns_pubkey: terms.seller_hns_refund_pubkey.clone(),
            btc_pubkey: terms.seller_btc_claim_pubkey.clone(),
            hash: None,
            start: fx::START,
        },
    };
    let mut trade = hx::agreed(role, &o.signed, me, &terms);
    trade.terms = None;
    trade.holdings = None;
    trade.request = Some(request);
    Waiting {
        maker,
        trade,
        terms,
    }
}

impl Waiting {
    fn answer(&self, from: &SecretKey, terms: Terms) -> Envelope {
        hx::envelope(
            from,
            &relay_msg::relay_pubkey_hex(&self.trade.relay_key),
            &self.trade.offer.offer.id(),
            &self.trade.trade_id,
            Body::Accept {
                terms: Box::new(terms),
            },
        )
    }

    /// Stores the trade, reads `answer` and returns the trade as stored.
    async fn reads(&self, answer: Envelope) -> Trade {
        let c = hx::conn();
        hx::account(&c, &fx::buyer_master());
        store::insert_trade(&c, &self.trade).unwrap();
        read(&c, vec![answer]).await;
        hx::stored(&c, &self.trade.trade_id)
    }
}

#[tokio::test]
async fn a_seller_taker_keeps_the_makers_exact_terms() {
    let w = waiting(Role::Seller, 0x11);
    let t = w.reads(w.answer(&w.maker, w.terms.clone())).await;
    assert_eq!(t.terms.as_ref(), Some(&w.terms));
    assert_eq!(
        t.counterparty_key,
        Some(relay_msg::relay_pubkey_hex(&w.maker))
    );
    let h = t.holdings.unwrap();
    assert_eq!(h.role, Role::Seller);
    assert!(!h.committed);
    assert_eq!(t.btc_sats, w.terms.btc_amount);
}

#[tokio::test]
async fn an_answer_to_a_trade_we_do_not_have_stores_nothing() {
    let w = waiting(Role::Buyer, 0x12);
    let c = hx::conn();
    hx::account(&c, &fx::buyer_master());
    // Another trade on the same key, so the inbox is read.
    let mut other = w.trade.clone();
    other.trade_id = hx::trade_id(0x13);
    store::insert_trade(&c, &other).unwrap();
    read(&c, vec![w.answer(&w.maker, w.terms.clone())]).await;
    assert!(store::trade(&c, P, &w.trade.trade_id).unwrap().is_none());
    assert!(hx::stored(&c, &other.trade_id).terms.is_none());
}

/// Every way the maker's answer can differ from what we asked for: the
/// trade keeps waiting, with no terms.
#[tokio::test]
async fn the_makers_terms_are_refused_when_anything_differs_from_the_take() {
    type Twist = fn(&mut Waiting) -> Envelope;
    let cases: Vec<(&str, Role, Twist)> = vec![
        // A stranger naming itself as the Seller in otherwise exact terms:
        // only the offer's maker may answer.
        ("not from the offer's maker", Role::Buyer, |w| {
            let stranger = relay_msg::new_relay_key();
            let mut t = w.terms.clone();
            t.seller_relay_pubkey = relay_msg::relay_pubkey_hex(&stranger);
            w.answer(&stranger, t)
        }),
        ("no record of our request", Role::Buyer, |w| {
            w.trade.request = None;
            w.answer(&w.maker, w.terms.clone())
        }),
        ("relay keys swapped", Role::Buyer, |w| {
            let mut t = w.terms.clone();
            std::mem::swap(&mut t.buyer_relay_pubkey, &mut t.seller_relay_pubkey);
            w.answer(&w.maker, t)
        }),
        ("the Seller's relay key not ours", Role::Seller, |w| {
            let mut t = w.terms.clone();
            t.seller_relay_pubkey = relay_msg::relay_pubkey_hex(&relay_msg::new_relay_key());
            w.answer(&w.maker, t)
        }),
        ("our HNS key changed", Role::Buyer, |w| {
            let mut t = w.terms.clone();
            t.buyer_hns_claim_pubkey = t.seller_hns_refund_pubkey.clone();
            w.answer(&w.maker, t)
        }),
        ("the Seller's BTC key changed", Role::Seller, |w| {
            let mut t = w.terms.clone();
            // Another valid key of the same wallet, so only our own record
            // of the request can tell.
            let other = crate::noncustodial::exchange::keys::trade_keys(
                &fx::seller_master(),
                fx::NET,
                0,
                9,
            )
            .unwrap();
            t.seller_btc_claim_pubkey = hex::encode(other.btc_pubkey);
            w.answer(&w.maker, t)
        }),
        ("our hash changed", Role::Buyer, |w| {
            let mut t = w.terms.clone();
            t.hash = "ab".repeat(32);
            w.answer(&w.maker, t)
        }),
        ("another amount", Role::Buyer, |w| {
            let mut t = w.terms.clone();
            t.hns_amount += 1;
            w.answer(&w.maker, t)
        }),
        ("another trade", Role::Seller, |w| {
            let mut t = w.terms.clone();
            t.trade_id = hx::trade_id(0xee);
            w.answer(&w.maker, t)
        }),
        ("not the offer's price", Role::Buyer, |w| {
            let mut t = w.terms.clone();
            t.price_msat_per_hns += 1;
            w.answer(&w.maker, t)
        }),
    ];
    for (n, (why, role, twist)) in cases.into_iter().enumerate() {
        let mut w = waiting(role, 0x20 + n as u8);
        let e = twist(&mut w);
        let t = w.reads(e).await;
        assert!(t.terms.is_none(), "{why}: the terms were kept");
        assert!(t.holdings.is_none(), "{why}");
        assert_eq!(t.counterparty_key, None, "{why}");
    }
}

/// A maker's own trade, or a taker's that already has terms, ignores a
/// second answer.
#[tokio::test]
async fn a_second_answer_changes_nothing() {
    let w = waiting(Role::Buyer, 0x31);
    let mut has_terms = w.trade.clone();
    has_terms.terms = Some(w.terms.clone());
    let mut other = w.terms.clone();
    other.start += 1;
    let c = hx::conn();
    hx::account(&c, &fx::buyer_master());
    hx::store_trade(&c, &has_terms);
    read(&c, vec![w.answer(&w.maker, other)]).await;
    assert_eq!(
        hx::stored(&c, &w.trade.trade_id).terms,
        Some(w.terms.clone())
    );
}

// ------------------------------------------------------- lock announcements

/// A trade of `role` with agreed terms; returns it with the counterparty's
/// relay key.
fn under_way(role: Role, n: u8) -> (Trade, SecretKey) {
    let me = relay_msg::new_relay_key();
    let them = relay_msg::new_relay_key();
    let o = hx::offer(Side::Sell);
    let id = hx::trade_id(n);
    let terms = match role {
        Role::Seller => hx::terms_with(&me, &them, &o.id, &id),
        Role::Buyer => hx::terms_with(&them, &me, &o.id, &id),
    };
    (hx::agreed(role, &o.signed, me, &terms), them)
}

fn announce(t: &Trade, from: &SecretKey, body: Body) -> Envelope {
    hx::envelope(
        from,
        &relay_msg::relay_pubkey_hex(&t.relay_key),
        &t.offer.offer.id(),
        &t.trade_id,
        body,
    )
}

fn lock(t: &Trade, txid: &str, vout: u32) -> LockAnnouncement {
    LockAnnouncement {
        terms_id: t.terms.as_ref().map(Terms::id).unwrap_or_default(),
        txid: txid.into(),
        vout,
    }
}

async fn stored_after(t: &Trade, msgs: Vec<Envelope>) -> Trade {
    let c = hx::conn();
    hx::account(&c, &fx::seller_master());
    hx::store_trade(&c, t);
    read(&c, msgs).await;
    hx::stored(&c, &t.trade_id)
}

fn btc_lock(t: &Trade) -> Option<LockRef> {
    t.holdings.as_ref().unwrap().btc_lock.clone()
}

#[tokio::test]
async fn the_seller_records_the_buyers_btc_lock_once() {
    let (t, buyer) = under_way(Role::Seller, 0x41);
    let first = announce(&t, &buyer, Body::BtcLocked(lock(&t, &"aa".repeat(32), 1)));
    let second = announce(&t, &buyer, Body::BtcLocked(lock(&t, &"bb".repeat(32), 0)));
    let got = stored_after(&t, vec![first, second]).await;
    assert_eq!(
        btc_lock(&got),
        Some(LockRef {
            txid: "aa".repeat(32),
            vout: 1
        }),
        "the first announcement stands"
    );
}

#[tokio::test]
async fn a_btc_lock_announcement_that_does_not_hold_is_dropped() {
    let txid = "aa".repeat(32);
    type Twist = fn(&Trade, &SecretKey, &str) -> Envelope;
    let cases: Vec<(&str, Twist)> = vec![
        ("from someone else", |t, _, txid| {
            announce(
                t,
                &relay_msg::new_relay_key(),
                Body::BtcLocked(lock(t, txid, 0)),
            )
        }),
        ("for other terms", |t, k, txid| {
            let mut a = lock(t, txid, 0);
            a.terms_id = "cd".repeat(32);
            announce(t, k, Body::BtcLocked(a))
        }),
        ("a malformed txid", |t, k, _| {
            announce(t, k, Body::BtcLocked(lock(t, "not a txid", 0)))
        }),
        ("for a trade we do not have", |t, k, txid| {
            let mut e = announce(t, k, Body::BtcLocked(lock(t, txid, 0)));
            e = hx::envelope(
                k,
                &e.message.to,
                &e.message.offer_id,
                &hx::trade_id(0xfe),
                e.message.body.clone(),
            );
            e
        }),
    ];
    for (n, (why, twist)) in cases.into_iter().enumerate() {
        let (t, buyer) = under_way(Role::Seller, 0x50 + n as u8);
        let got = stored_after(&t, vec![twist(&t, &buyer, &txid)]).await;
        assert_eq!(btc_lock(&got), None, "{why}");
    }
}

#[tokio::test]
async fn a_lock_announced_before_the_terms_is_dropped() {
    let (mut t, seller) = under_way(Role::Buyer, 0x61);
    let a = lock(&t, &"aa".repeat(32), 0);
    t.terms = None;
    t.holdings = None;
    let got = stored_after(&t, vec![announce(&t, &seller, Body::HnsLocked(a))]).await;
    assert_eq!(got.hns_lock, None);
}

/// The Buyer has no use for a BTC lock announcement (it made the lock), and
/// the Seller none for an HNS one.
#[tokio::test]
async fn an_announcement_of_ones_own_lock_is_ignored() {
    let (t, seller) = under_way(Role::Buyer, 0x71);
    let got = stored_after(
        &t,
        vec![announce(
            &t,
            &seller,
            Body::BtcLocked(lock(&t, &"aa".repeat(32), 0)),
        )],
    )
    .await;
    assert_eq!(btc_lock(&got), None);

    let (t, buyer) = under_way(Role::Seller, 0x72);
    let got = stored_after(
        &t,
        vec![announce(
            &t,
            &buyer,
            Body::HnsLocked(lock(&t, &"aa".repeat(32), 0)),
        )],
    )
    .await;
    assert_eq!(got.hns_lock, None);
    assert_eq!(got.holdings.unwrap().hns_lock, None);
}

/// The Seller's announced coin is the Buyer's preferred lock, kept from the
/// first announcement.
#[tokio::test]
async fn the_buyer_records_the_sellers_hns_lock_once() {
    let (t, seller) = under_way(Role::Buyer, 0x81);
    let first = announce(&t, &seller, Body::HnsLocked(lock(&t, &"cc".repeat(32), 2)));
    let second = announce(&t, &seller, Body::HnsLocked(lock(&t, &"dd".repeat(32), 0)));
    let got = stored_after(&t, vec![first, second]).await;
    assert_eq!(got.hns_lock, Some(("cc".repeat(32), 2)));
    assert_eq!(
        got.holdings.unwrap().hns_lock,
        Some(LockRef {
            txid: "cc".repeat(32),
            vout: 2
        })
    );
}

// -------------------------------------------------------------- a decline

fn decline(t: &Trade, from: &SecretKey, reason: &str) -> Envelope {
    announce(
        t,
        from,
        Body::Decline {
            reason: reason.into(),
        },
    )
}

/// Without a counterparty key yet (the taker's trade before the terms), a
/// decline is taken from the offer's maker; it ends the trade, its reason
/// cut to 200 characters.
#[tokio::test]
async fn the_makers_decline_ends_a_trade_before_the_commit() {
    let w = waiting(Role::Buyer, 0x91);
    let long = "x".repeat(500);
    let c = hx::conn();
    hx::account(&c, &fx::buyer_master());
    store::insert_trade(&c, &w.trade).unwrap();
    let e = hx::envelope(
        &w.maker,
        &relay_msg::relay_pubkey_hex(&w.trade.relay_key),
        &w.trade.offer.offer.id(),
        &w.trade.trade_id,
        Body::Decline {
            reason: long.clone(),
        },
    );
    read(&c, vec![e]).await;
    let got = hx::stored(&c, &w.trade.trade_id);
    assert_eq!(got.declined, Some("x".repeat(200)));
    assert_eq!(got.status, Some(Status::Expired));
    assert_eq!(got.terminal_at, Some(fx::START + 30));
    assert!(got.finished);
}

#[tokio::test]
async fn a_decline_from_someone_else_or_after_the_commit_changes_nothing() {
    // From a stranger, on a trade whose counterparty is known.
    let (mut t, buyer) = under_way(Role::Seller, 0xa1);
    t.counterparty_key = Some(relay_msg::relay_pubkey_hex(&buyer));
    let got = stored_after(&t, vec![decline(&t, &relay_msg::new_relay_key(), "no")]).await;
    assert_eq!(got.declined, None);
    assert!(!got.finished);

    // From the counterparty, after our Commit: the chains decide.
    let (mut t, seller) = under_way(Role::Buyer, 0xa2);
    t.counterparty_key = Some(relay_msg::relay_pubkey_hex(&seller));
    let c = hx::conn();
    hx::account(&c, &fx::buyer_master());
    hx::store_trade(&c, &t);
    let mut s = hx::stored(&c, &t.trade_id);
    let mut h = t.holdings.clone().unwrap();
    h.committed = true;
    s.holdings = Some(h);
    assert!(store::commit_trade(&c, &mut s, fx::START + 1).unwrap());
    read(&c, vec![decline(&t, &seller, "changed my mind")]).await;
    let got = hx::stored(&c, &t.trade_id);
    assert_eq!(got.declined, None);
    assert!(!got.finished);

    // About a trade we do not have: nothing to end.
    let c = hx::conn();
    hx::account(&c, &fx::buyer_master());
    let (t, seller) = under_way(Role::Buyer, 0xa3);
    hx::store_trade(&c, &t);
    let mut stray = decline(&t, &seller, "no");
    stray = hx::envelope(
        &seller,
        &stray.message.to,
        &stray.message.offer_id,
        &hx::trade_id(0xa4),
        stray.message.body.clone(),
    );
    read(&c, vec![stray]).await;
    assert!(store::trade(&c, P, &hx::trade_id(0xa4)).unwrap().is_none());
    assert_eq!(hx::stored(&c, &t.trade_id).declined, None);
}

/// Terms agreed but no holdings stored (a row from before holdings were
/// kept with the terms): the Buyer still keeps the announced coin on the
/// trade, and the Seller's record is unchanged.
#[tokio::test]
async fn an_announcement_to_a_trade_without_holdings_keeps_what_it_can() {
    let (mut t, seller) = under_way(Role::Buyer, 0xb1);
    t.holdings = None;
    let a = Body::HnsLocked(lock(&t, &"cc".repeat(32), 0));
    let got = stored_after(&t, vec![announce(&t, &seller, a)]).await;
    assert_eq!(got.hns_lock, Some(("cc".repeat(32), 0)));
    assert!(got.holdings.is_none());

    let (mut t, buyer) = under_way(Role::Seller, 0xb2);
    t.holdings = None;
    let a = Body::BtcLocked(lock(&t, &"aa".repeat(32), 0));
    let got = stored_after(&t, vec![announce(&t, &buyer, a)]).await;
    assert!(got.holdings.is_none());
    assert_eq!(got.hns_lock, None);
}
