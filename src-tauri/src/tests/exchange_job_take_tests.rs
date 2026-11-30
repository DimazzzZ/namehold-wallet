//! The maker's side of a take (`job::on_take`): every refusal of a take
//! that is not for one of our live offers, is malformed or breaks the offer,
//! and the answer with our public half of the terms on both sides of the
//! book.

use super::exchange_fixture as fx;
use super::exchange_job_harness::{self as hx, Point, HNS, P};
use crate::exchange_io::job::tick;
use crate::exchange_io::meeting::MeetingPoint;
use crate::exchange_io::store::{self, OwnOffer};
use crate::noncustodial::exchange::engine::Role;
use crate::noncustodial::exchange::keys;
use crate::noncustodial::exchange::relay_msg::{self, Body, Envelope, Side, TakeRequest};

/// A Buyer's take of `hns` (its keys and hash, trade index `n`).
fn buyers_take(n: u8, hns: u64) -> TakeRequest {
    let b = keys::trade_keys(&fx::buyer_master(), fx::NET, 0, n as u32).unwrap();
    TakeRequest {
        hns_amount: hns,
        hns_pubkey: hex::encode(b.hns_pubkey),
        btc_pubkey: hex::encode(b.btc_pubkey),
        hash: Some(hex::encode(b.hash(&fx::NONCE))),
        start: fx::START,
    }
}

/// A Seller's take of `hns`: its keys, no hash.
fn sellers_take(n: u8, hns: u64) -> TakeRequest {
    let s = keys::trade_keys(&fx::seller_master(), fx::NET, 0, n as u32).unwrap();
    TakeRequest {
        hns_amount: hns,
        hns_pubkey: hex::encode(s.hns_pubkey),
        btc_pubkey: hex::encode(s.btc_pubkey),
        hash: None,
        start: fx::START,
    }
}

/// `req` from a fresh taker to `o`'s key, as trade `n`.
fn take(o: &OwnOffer, n: u8, req: TakeRequest) -> (secp256k1::SecretKey, Envelope) {
    let taker = relay_msg::new_relay_key();
    let e = hx::envelope(
        &taker,
        &relay_msg::relay_pubkey_hex(&o.relay_key),
        &o.id,
        &hx::trade_id(n),
        Body::Take(req),
    );
    (taker, e)
}

/// A maker of `side` with offer `o` stored, ticking once over `msgs`.
async fn maker_reads(
    side: Side,
    o: &OwnOffer,
    msgs: Vec<Envelope>,
) -> (rusqlite::Connection, Point) {
    let c = hx::conn();
    let m = match side {
        Side::Sell => fx::seller_master(),
        Side::Buy => fx::buyer_master(),
    };
    hx::account(&c, &m);
    store::insert_offer(&c, P, o, fx::START).unwrap();
    let point = Point::with(msgs);
    tick(&hx::ctx(
        &c,
        Some(&point as &dyn MeetingPoint),
        fx::START + 10,
    ))
    .await;
    (c, point)
}

fn declined(point: &Point) -> Vec<String> {
    point
        .sent_bodies()
        .into_iter()
        .filter_map(|b| match b {
            Body::Decline { reason } => Some(reason),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_take_of_an_offer_not_ours_or_not_live_gets_no_answer() {
    let o = hx::offer(Side::Sell);
    let other = hx::offer(Side::Sell);
    // Sent to our key, naming an offer we never made.
    let (_, mut stranger) = take(&o, 0x11, buyers_take(0, 2_000 * HNS));
    let k = relay_msg::new_relay_key();
    stranger = hx::envelope(
        &k,
        &stranger.message.to,
        &other.id,
        &hx::trade_id(0x11),
        stranger.message.body.clone(),
    );
    let (c, point) = maker_reads(Side::Sell, &o, vec![stranger]).await;
    assert!(store::trade(&c, P, &hx::trade_id(0x11)).unwrap().is_none());
    assert!(point.sent.lock().unwrap().is_empty());

    // Our offer, withdrawn: read on a trade's key, still not answered.
    let c = hx::conn();
    hx::account(&c, &fx::seller_master());
    store::insert_offer(&c, P, &o, fx::START).unwrap();
    store::withdraw_offer(&c, P, &o.id).unwrap();
    let mut t = hx::agreed(Role::Seller, &o.signed, o.relay_key, &fx::trade().terms);
    t.trade_id = hx::trade_id(0x12);
    hx::store_trade(&c, &t);
    let (_, late) = take(&o, 0x13, buyers_take(0, 2_000 * HNS));
    let point = Point::with(vec![late]);
    tick(&hx::ctx(
        &c,
        Some(&point as &dyn MeetingPoint),
        fx::START + 10,
    ))
    .await;
    assert!(store::trade(&c, P, &hx::trade_id(0x13)).unwrap().is_none());
    assert!(point.sent.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_take_addressed_to_another_key_gets_no_answer() {
    let o = hx::offer(Side::Sell);
    let taker = relay_msg::new_relay_key();
    let elsewhere = relay_msg::relay_pubkey_hex(&relay_msg::new_relay_key());
    let e = hx::envelope(
        &taker,
        &elsewhere,
        &o.id,
        &hx::trade_id(0x21),
        Body::Take(buyers_take(0, 2_000 * HNS)),
    );
    let (c, point) = maker_reads(Side::Sell, &o, vec![e]).await;
    assert!(store::trade(&c, P, &hx::trade_id(0x21)).unwrap().is_none());
    assert!(point.sent.lock().unwrap().is_empty());
}

/// A relay may hand the same take over twice: it is answered once.
#[tokio::test]
async fn a_take_already_answered_is_not_answered_again() {
    let o = hx::offer(Side::Sell);
    let (_, e) = take(&o, 0x31, buyers_take(0, 2_000 * HNS));
    let (c, point) = maker_reads(Side::Sell, &o, vec![e.clone(), e]).await;
    let t = hx::stored(&c, &hx::trade_id(0x31));
    assert_eq!(t.role, Role::Seller);
    assert!(t.maker);
    let accepts = point
        .sent_bodies()
        .into_iter()
        .filter(|b| matches!(b, Body::Accept { .. }))
        .count();
    assert_eq!(accepts, 1);
}

#[tokio::test]
async fn a_take_beyond_the_open_trades_an_offer_allows_is_declined() {
    use crate::exchange_io::job::MAX_OPEN_PER_OFFER;
    let o = hx::offer(Side::Sell);
    let msgs: Vec<Envelope> = (0..=MAX_OPEN_PER_OFFER as u8)
        .map(|n| take(&o, 0x40 + n, buyers_take(n, 2_000 * HNS)).1)
        .collect();
    let (c, point) = maker_reads(Side::Sell, &o, msgs).await;
    let kept = store::trades(&c, P).unwrap().len();
    assert_eq!(kept, MAX_OPEN_PER_OFFER);
    assert_eq!(
        declined(&point),
        vec!["the maker has too many trades open on this offer".to_owned()]
    );
}

#[tokio::test]
async fn a_take_with_a_malformed_key_or_hash_gets_no_answer() {
    let o = hx::offer(Side::Sell);
    let mut bad_key = buyers_take(0, 2_000 * HNS);
    bad_key.btc_pubkey = "zz".repeat(33);
    let mut short_key = buyers_take(1, 2_000 * HNS);
    short_key.hns_pubkey = "02".into();
    let mut bad_hash = buyers_take(2, 2_000 * HNS);
    bad_hash.hash = Some("not hex".into());
    let msgs = vec![
        take(&o, 0x51, bad_key).1,
        take(&o, 0x52, short_key).1,
        take(&o, 0x53, bad_hash).1,
    ];
    let (c, point) = maker_reads(Side::Sell, &o, msgs).await;
    assert!(store::trades(&c, P).unwrap().is_empty());
    assert!(point.sent.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_take_of_a_sell_offer_without_the_buyers_hash_is_declined() {
    let o = hx::offer(Side::Sell);
    let mut req = buyers_take(0, 2_000 * HNS);
    req.hash = None;
    let (c, point) = maker_reads(Side::Sell, &o, vec![take(&o, 0x61, req).1]).await;
    assert!(store::trades(&c, P).unwrap().is_empty());
    assert_eq!(declined(&point), vec!["a buyer's take carries the hash"]);
}

/// Terms the offer does not allow are declined with the reason the terms
/// check gives, and nothing is stored.
#[tokio::test]
async fn a_take_outside_the_offer_is_declined_with_the_terms_check() {
    let o = hx::offer(Side::Sell);
    let (c, point) = maker_reads(
        Side::Sell,
        &o,
        vec![take(&o, 0x71, buyers_take(0, 100 * HNS)).1],
    )
    .await;
    assert!(store::trades(&c, P).unwrap().is_empty());
    let why = declined(&point);
    assert_eq!(why.len(), 1);
    assert!(why[0].contains("an amount outside the offer"), "{why:?}");
}

#[tokio::test]
async fn a_take_of_a_buy_offer_carrying_a_hash_is_declined() {
    let o = hx::offer(Side::Buy);
    let mut req = sellers_take(0, 2_000 * HNS);
    req.hash = Some("ab".repeat(32));
    let (c, point) = maker_reads(Side::Buy, &o, vec![take(&o, 0x81, req).1]).await;
    assert!(store::trades(&c, P).unwrap().is_empty());
    assert_eq!(declined(&point), vec!["a seller's take carries no hash"]);
}

#[tokio::test]
async fn a_buy_offer_with_no_pooled_hash_left_declines_the_take() {
    let o = hx::offer(Side::Buy);
    let (c, point) = maker_reads(
        Side::Buy,
        &o,
        vec![take(&o, 0x91, sellers_take(0, 2_000 * HNS)).1],
    )
    .await;
    assert!(store::trades(&c, P).unwrap().is_empty());
    assert_eq!(
        declined(&point),
        vec!["the maker has no trade left on this offer; it must renew it"]
    );
}

/// The maker of a buy offer answers a Seller's take with a pooled hash and
/// its own keys at that hash's trade index; the taker is the Seller.
#[tokio::test]
async fn a_buy_offer_answers_a_sellers_take_with_a_pooled_hash() {
    let o = hx::offer(Side::Buy);
    let c = hx::conn();
    hx::account(&c, &fx::buyer_master());
    store::insert_offer(&c, P, &o, fx::START).unwrap();
    let k = keys::trade_keys(&fx::buyer_master(), fx::NET, 0, 4).unwrap();
    let hash = k.hash(&fx::NONCE);
    store::insert_hashes(&c, P, &[(4, hash, fx::NONCE)]).unwrap();
    let (taker, e) = take(&o, 0xa1, sellers_take(0, 2_000 * HNS));
    let point = Point::with(vec![e]);
    tick(&hx::ctx(
        &c,
        Some(&point as &dyn MeetingPoint),
        fx::START + 10,
    ))
    .await;

    let t = hx::stored(&c, &hx::trade_id(0xa1));
    assert_eq!(t.role, Role::Buyer);
    assert_eq!(t.trade_index, 4);
    assert_eq!(t.secret_nonce, Some(fx::NONCE));
    let terms = t.terms.clone().unwrap();
    assert_eq!(terms.hash, hex::encode(hash));
    assert_eq!(terms.buyer_hns_claim_pubkey, hex::encode(k.hns_pubkey));
    assert_eq!(terms.buyer_btc_refund_pubkey, hex::encode(k.btc_pubkey));
    let s = sellers_take(0, 0);
    assert_eq!(terms.seller_hns_refund_pubkey, s.hns_pubkey);
    assert_eq!(terms.seller_btc_claim_pubkey, s.btc_pubkey);
    assert_eq!(
        terms.seller_relay_pubkey,
        relay_msg::relay_pubkey_hex(&taker)
    );
    assert_eq!(
        terms.buyer_relay_pubkey,
        relay_msg::relay_pubkey_hex(&o.relay_key)
    );
    match point.sent_bodies().as_slice() {
        [Body::Accept { terms: sent }] => assert_eq!(**sent, terms),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        store::take_hash(&c, P).unwrap(),
        None,
        "the pooled hash is used up"
    );
}
