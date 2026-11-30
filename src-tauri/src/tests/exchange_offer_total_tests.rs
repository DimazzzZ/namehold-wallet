//! An offer's optional total (kept only on this device): what counts against
//! it, a take above what is left, and an offer that is sold.

use rusqlite::Connection;

use super::exchange_fake_btc::FakeRelay;
use super::exchange_fixture as fx;
use crate::exchange_io::job::{offer_hns_left, tick, Ctx};
use crate::exchange_io::meeting::MeetingPoint;
use crate::exchange_io::store::{self, OwnOffer, Trade};
use crate::noncustodial::exchange::engine::{Attention, Chain, Role, Status};
use crate::noncustodial::exchange::keys;
use crate::noncustodial::exchange::relay_msg::{
    self, Body, Message, Offer, Side, SignedOffer, TakeRequest,
};

const HNS: u64 = 1_000_000;

fn conn() -> Connection {
    let c = Connection::open_in_memory().unwrap();
    crate::db::migrations::run(&c).unwrap();
    c
}

fn account(c: &Connection) {
    let m = fx::seller_master();
    store::insert_account(
        c,
        &store::Account {
            profile_id: "p".into(),
            network: "regtest".into(),
            btc_xpub: crate::noncustodial::exchange::btc_account::account_xpub(&m, fx::NET, 0)
                .unwrap(),
            swap_xpub: keys::branch_xpub(&m, fx::NET, 0).unwrap(),
            account: 0,
            next_trade_index: 0,
            next_btc_receive: 0,
            next_btc_change: 0,
        },
        fx::START,
    )
    .unwrap();
}

/// A live sell offer of this profile: 1,000 to 10,000 HNS a trade.
fn offer(total: Option<u64>) -> OwnOffer {
    let key = relay_msg::new_relay_key();
    let signed = Offer {
        version: relay_msg::MSG_VERSION,
        network: "regtest".into(),
        side: Side::Sell,
        price_msat_per_hns: fx::PRICE,
        min_hns: 1_000 * HNS,
        max_hns: 10_000 * HNS,
        maker_relay_pubkey: relay_msg::relay_pubkey_hex(&key),
        created_at: fx::START,
        expires_at: fx::START + 7 * 24 * 3600,
        nonce: relay_msg::random_hex16(),
    }
    .sign(&key)
    .unwrap();
    OwnOffer {
        id: signed.offer.id(),
        network: "regtest".into(),
        side: Side::Sell,
        signed,
        relay_key: key,
        live: true,
        last_published_at: None,
        last_error: None,
        total_hns: total,
    }
}

fn trade_of(o: &SignedOffer, n: u8, hns: u64, status: Option<Status>) -> Trade {
    let ended = status.as_ref().is_some_and(Status::is_terminal);
    Trade {
        profile_id: "p".into(),
        trade_id: format!("{n:02x}").repeat(16),
        network: "regtest".into(),
        role: Role::Seller,
        maker: true,
        offer: o.clone(),
        trade_index: n as u32,
        relay_key: relay_msg::new_relay_key(),
        counterparty_key: None,
        hns_amount: hns,
        btc_sats: 0,
        price_msat: fx::PRICE,
        terms: None,
        holdings: None,
        status,
        declined: None,
        last_error: None,
        watchtower: "none".into(),
        hns_lock: None,
        request: None,
        secret_nonce: None,
        terminal_at: None,
        finished: ended,
        version: 0,
        created_at: fx::START,
        updated_at: fx::START,
    }
}

fn store_trade(c: &Connection, t: &Trade) {
    let mut t = t.clone();
    store::insert_trade(c, &t).unwrap();
    assert!(store::update_trade(c, &mut t, fx::START).unwrap());
}

#[test]
fn what_counts_against_an_offers_total() {
    let o = offer(None).signed;
    let other = offer(None).signed;
    let id = o.offer.id();
    let counted = [
        trade_of(&o, 1, 100 * HNS, Some(Status::Completed)),
        trade_of(
            &o,
            2,
            200 * HNS,
            Some(Status::AwaitingHnsLock {
                confirmations: 0,
                needed: 1,
            }),
        ),
        trade_of(
            &o,
            3,
            400 * HNS,
            Some(Status::NeedsAttention {
                reason: Attention::SellerLockedWrongAmount,
                chain: Chain::Hns,
            }),
        ),
        trade_of(&o, 4, 800 * HNS, None), // negotiating
    ];
    let mut declined = trade_of(&o, 5, 1_600 * HNS, None);
    declined.declined = Some("no".into());
    let not_counted = [
        trade_of(
            &o,
            6,
            3_200 * HNS,
            Some(Status::Refunded { chain: Chain::Hns }),
        ),
        trade_of(&o, 7, 6_400 * HNS, Some(Status::Expired)),
        declined,
        trade_of(&other, 8, 12_800 * HNS, Some(Status::Completed)),
    ];
    let all: Vec<Trade> = counted.iter().chain(not_counted.iter()).cloned().collect();
    assert_eq!(offer_hns_left(10_000 * HNS, &all, &id), 8_500 * HNS);
    for t in &counted {
        let alone = std::slice::from_ref(t);
        assert_eq!(
            offer_hns_left(10_000 * HNS, alone, &id),
            10_000 * HNS - t.hns_amount,
            "{:?} counts",
            t.status
        );
    }
    for t in &not_counted {
        let alone = std::slice::from_ref(t);
        assert_eq!(
            offer_hns_left(10_000 * HNS, alone, &id),
            10_000 * HNS,
            "{:?} / {:?} does not count",
            t.status,
            t.declined
        );
    }
    assert_eq!(offer_hns_left(1_000 * HNS, &all, &id), 0, "saturates");
}

#[test]
fn an_offers_total_survives_the_store() {
    let c = conn();
    let without = offer(None);
    let with = offer(Some(416_000 * HNS));
    store::insert_offer(&c, "p", &without, fx::START).unwrap();
    store::insert_offer(&c, "p", &with, fx::START + 1).unwrap();
    let got = store::offers(&c, "p").unwrap();
    let total = |id: &str| got.iter().find(|o| o.id == id).unwrap().total_hns;
    assert_eq!(total(&without.id), None);
    assert_eq!(total(&with.id), Some(416_000 * HNS));
}

fn take(o: &OwnOffer, n: u8, hns: u64) -> relay_msg::Envelope {
    let taker = relay_msg::new_relay_key();
    let b = keys::trade_keys(&fx::buyer_master(), fx::NET, 0, n as u32).unwrap();
    Message {
        version: relay_msg::MSG_VERSION,
        network: "regtest".into(),
        offer_id: o.id.clone(),
        trade_id: format!("{n:02x}").repeat(16),
        from: relay_msg::relay_pubkey_hex(&taker),
        to: relay_msg::relay_pubkey_hex(&o.relay_key),
        sent_at: fx::START,
        body: Body::Take(TakeRequest {
            hns_amount: hns,
            hns_pubkey: hex::encode(b.hns_pubkey),
            btc_pubkey: hex::encode(b.btc_pubkey),
            hash: Some(hex::encode(b.hash(&fx::NONCE))),
            start: fx::START,
        }),
    }
    .sign(&taker)
    .unwrap()
}

fn ctx<'a>(c: &'a Connection, relay: &'a FakeRelay, now: u64) -> Ctx<'a> {
    Ctx {
        conn: c,
        profile_id: "p",
        network: fx::NET,
        policy: fx::policy(),
        node: None,
        sources: &[],
        relay: Some(relay as &dyn MeetingPoint),
        watchtower: None,
        now,
    }
}

/// 12,000 HNS in total, 8,000 sold: a take of 5,000 is declined with what is
/// left, one of 4,000 is answered.
#[tokio::test]
async fn a_take_above_what_is_left_is_declined() {
    let c = conn();
    account(&c);
    let o = offer(Some(12_000 * HNS));
    store::insert_offer(&c, "p", &o, fx::START).unwrap();
    store_trade(
        &c,
        &trade_of(&o.signed, 0x10, 8_000 * HNS, Some(Status::Completed)),
    );
    let relay = FakeRelay::default();
    relay
        .messages
        .lock()
        .unwrap()
        .push(take(&o, 0x21, 5_000 * HNS));
    relay
        .messages
        .lock()
        .unwrap()
        .push(take(&o, 0x22, 4_000 * HNS));
    let report = tick(&ctx(&c, &relay, fx::START + 10)).await;
    let sent = relay.messages.lock().unwrap().clone();
    let answer = |n: u8| {
        sent.iter()
            .find(|e| {
                e.message.trade_id == format!("{n:02x}").repeat(16)
                    && e.message.from == relay_msg::relay_pubkey_hex(&o.relay_key)
            })
            .map(|e| e.message.body.clone())
    };
    match answer(0x21) {
        Some(Body::Decline { reason }) => assert_eq!(
            reason, "only 4000.000000 HNS are left on this offer",
            "{reason}"
        ),
        other => panic!("{other:?} / {:?}", report.errors),
    }
    assert!(
        store::trade(&c, "p", &"21".repeat(16)).unwrap().is_none(),
        "a declined take stores no trade"
    );
    assert!(
        matches!(answer(0x22), Some(Body::Accept { .. })),
        "{:?} / {:?}",
        answer(0x22),
        report.errors
    );
}

/// An offer whose total has less left than its smallest trade is withdrawn
/// here and on the meeting point; one with enough left stays and is renewed.
#[tokio::test]
async fn a_sold_offer_is_withdrawn_and_one_with_enough_left_stays() {
    let c = conn();
    account(&c);
    let sold = offer(Some(10_500 * HNS));
    let open = offer(Some(11_000 * HNS));
    for o in [&sold, &open] {
        store::insert_offer(&c, "p", o, fx::START).unwrap();
        store_trade(
            &c,
            &trade_of(
                &o.signed,
                if o.id == sold.id { 0x31 } else { 0x32 },
                10_000 * HNS,
                Some(Status::Completed),
            ),
        );
    }
    let relay = FakeRelay::default();
    relay
        .offers
        .lock()
        .unwrap()
        .extend([sold.signed.clone(), open.signed.clone()]);
    tick(&ctx(&c, &relay, fx::START + 10)).await;
    let mine = store::offers(&c, "p").unwrap();
    let live = |id: &str| mine.iter().find(|o| o.id == id).unwrap().live;
    assert!(!live(&sold.id), "500 HNS left, below the 1,000 minimum");
    assert!(live(&open.id), "1,000 HNS left, a whole smallest trade");
    let listed: Vec<String> = relay
        .offers
        .lock()
        .unwrap()
        .iter()
        .map(|o| o.offer.id())
        .collect();
    assert_eq!(
        listed,
        vec![open.id.clone()],
        "the sold offer left the relay"
    );
}

/// A meeting point that records whose inbox was read.
#[derive(Default)]
struct Recording {
    inner: FakeRelay,
    asked: std::sync::Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl MeetingPoint for Recording {
    async fn publish_offer(
        &self,
        o: &SignedOffer,
        key: &secp256k1::SecretKey,
    ) -> Result<(), crate::error::AppError> {
        self.inner.publish_offer(o, key).await
    }
    async fn withdraw_offer(
        &self,
        o: &SignedOffer,
        signature: &str,
        key: &secp256k1::SecretKey,
    ) -> Result<(), crate::error::AppError> {
        self.inner.withdraw_offer(o, signature, key).await
    }
    async fn offers(
        &self,
        network: &str,
        now: u64,
    ) -> Result<(Vec<SignedOffer>, usize), crate::error::AppError> {
        self.inner.offers(network, now).await
    }
    async fn send(
        &self,
        e: &relay_msg::Envelope,
        key: &secp256k1::SecretKey,
    ) -> Result<(), crate::error::AppError> {
        self.inner.send(e, key).await
    }
    async fn inbox(
        &self,
        key: &secp256k1::SecretKey,
        network: &str,
        cursor: Option<&str>,
    ) -> Result<(Vec<relay_msg::Envelope>, Option<String>), crate::error::AppError> {
        self.asked
            .lock()
            .unwrap()
            .push(relay_msg::relay_pubkey_hex(key));
        self.inner.inbox(key, network, cursor).await
    }
}

/// The take that sells the last of a total withdraws its offer at the next
/// heartbeat while that trade is still under way: the maker must go on
/// reading the trade's messages (the buyer's lock announcement) on the
/// offer's key.
#[tokio::test]
async fn a_maker_trade_of_a_withdrawn_offer_still_reads_its_messages() {
    let c = conn();
    account(&c);
    let o = offer(Some(10_000 * HNS));
    store::insert_offer(&c, "p", &o, fx::START).unwrap();
    store::withdraw_offer(&c, "p", &o.id).unwrap();
    let mut t = trade_of(&o.signed, 0x41, 10_000 * HNS, None);
    t.relay_key = o.relay_key;
    store::insert_trade(&c, &t).unwrap();
    let relay = Recording::default();
    let ctx = Ctx {
        conn: &c,
        profile_id: "p",
        network: fx::NET,
        policy: fx::policy(),
        node: None,
        sources: &[],
        relay: Some(&relay as &dyn MeetingPoint),
        watchtower: None,
        now: fx::START + 10,
    };
    tick(&ctx).await;
    assert!(
        store::trade(&c, "p", &t.trade_id)
            .unwrap()
            .unwrap()
            .status
            .is_none(),
        "still negotiating"
    );
    assert!(
        relay
            .asked
            .lock()
            .unwrap()
            .contains(&relay_msg::relay_pubkey_hex(&o.relay_key)),
        "the trade's inbox was read"
    );
}

/// Takes nobody has funded yet must not end an offer for good: a stranger
/// could take what is left in a few unfunded takes, let the offer be
/// withdrawn, and let the takes expire. The heartbeat counts only trades
/// past the Buyer's Commit; uncommitted takes still refuse larger takes.
#[tokio::test]
async fn uncommitted_takes_do_not_sell_an_offer_out_but_committed_ones_do() {
    let c = conn();
    account(&c);
    let o = offer(Some(11_000 * HNS));
    store::insert_offer(&c, "p", &o, fx::START).unwrap();
    let mut ids = Vec::new();
    for (n, hns) in [(0x51u8, 6_000 * HNS), (0x52, 4_500 * HNS)] {
        let mut t = trade_of(&o.signed, n, hns, None);
        t.relay_key = o.relay_key;
        t.terms = Some(fx::trade().terms.clone());
        t.holdings = Some(crate::exchange_io::job::uncommitted(
            Role::Seller,
            &fx::trade().terms,
        ));
        assert!(crate::exchange_io::job::holds_a_slot(&t));
        store_trade(&c, &t);
        ids.push(t.trade_id);
    }
    let relay = FakeRelay::default();
    relay.offers.lock().unwrap().push(o.signed.clone());
    tick(&ctx(&c, &relay, fx::START + 10)).await;
    let live = || {
        store::offers(&c, "p")
            .unwrap()
            .iter()
            .find(|x| x.id == o.id)
            .unwrap()
            .live
    };
    assert!(live(), "500 HNS left only by uncommitted takes: kept");
    assert_eq!(relay.offers.lock().unwrap().len(), 1, "still listed");
    // The same takes, now committed and under way.
    for id in &ids {
        let mut t = store::trade(&c, "p", id).unwrap().unwrap();
        let mut h = fx::trade().seller();
        h.committed = true;
        t.holdings = Some(h);
        t.status = Some(Status::AwaitingHnsLock {
            confirmations: 0,
            needed: 1,
        });
        assert!(store::commit_trade(&c, &mut t, fx::START + 20).unwrap());
        assert!(!crate::exchange_io::job::holds_a_slot(&t));
    }
    tick(&ctx(&c, &relay, fx::START + 30)).await;
    assert!(!live(), "500 HNS left after committed trades: sold");
    assert!(relay.offers.lock().unwrap().is_empty(), "left the relay");
}
