//! The job's tick around the messages: the chains' step and what it tells
//! the person, the heartbeat, the lock's re-announcement, the watchtower,
//! and a meeting point that fails or eats the tick's budget.

use rusqlite::Connection;

use super::exchange_fixture as fx;
use super::exchange_job_harness::{self as hx, BlindBtc, Point, Tower, P};
use super::mock_node_rpc::{node_status_with_indexes, MockNodeRpc};
use crate::exchange_io::btc_source::BtcSource;
use crate::exchange_io::job::{event_text, tick, Ctx, Event, FOLLOW_AFTER_END_SECS};
use crate::exchange_io::meeting::MeetingPoint;
use crate::exchange_io::store::{self, Trade};
use crate::noncustodial::exchange::engine::{Attention, Chain, Holdings, Role, Status};
use crate::noncustodial::exchange::relay_msg::{self, Body, Side};
use crate::noncustodial::node_rpc::NodeRpc;
use crate::noncustodial::rpc::BlockchainInfo;
use crate::noncustodial::tx::Outpoint;

const NOW: u64 = fx::START + 60;

/// The HNS chain as an indexed regtest node shows it: tip 100 at `mtp`,
/// these transactions (hex, height) at the lock's address.
fn hns_node(mtp: u64, txs: Vec<(String, i64)>) -> MockNodeRpc {
    MockNodeRpc::new()
        .with_node_status(node_status_with_indexes(true, true))
        .with_blockchain_info(BlockchainInfo {
            blocks: 100,
            chain: Some("regtest".into()),
            mediantime: Some(mtp),
            ..Default::default()
        })
        .with_txs_by_address(
            txs.into_iter()
                .map(|(hex, height)| serde_json::json!({ "hex": hex, "height": height }))
                .collect(),
        )
}

/// The Buyer's claim of the fixture trade's HNS lock, with the secret.
fn claim_hex(f: &fx::Trade) -> String {
    let lock = f.hns_lock();
    let mut hash = [0u8; 32];
    hex::decode_to_slice(&lock.txid, &mut hash).unwrap();
    f.buyer
        .hns_claim
        .finish(
            fx::NET,
            &f.terms.hns_params().unwrap(),
            Outpoint {
                hash,
                index: lock.vout,
            },
            &f.secret(),
        )
        .unwrap()
        .to_hex()
}

/// The fixture trade, committed by `role` with `h`, stored as trade `n`.
fn committed(c: &Connection, role: Role, h: Holdings, n: u8) -> Trade {
    let f = fx::trade();
    let o = hx::offer(Side::Sell);
    let mut t = hx::agreed(role, &o.signed, relay_msg::new_relay_key(), &f.terms);
    t.trade_id = hx::trade_id(n);
    t.holdings = Some(h);
    hx::store_trade(c, &t);
    hx::stored(c, &t.trade_id)
}

struct Chains {
    node: MockNodeRpc,
    sources: Vec<Box<dyn BtcSource>>,
}

impl Chains {
    fn new(node: MockNodeRpc, btc: BlindBtc) -> Chains {
        Chains {
            node,
            sources: vec![Box::new(btc)],
        }
    }

    fn ctx<'a>(&'a self, c: &'a Connection, now: u64) -> Ctx<'a> {
        Ctx {
            node: Some(&self.node as &dyn NodeRpc),
            sources: &self.sources,
            ..hx::ctx(c, None, now)
        }
    }
}

fn blind() -> BlindBtc {
    BlindBtc {
        mtp: NOW,
        ..Default::default()
    }
}

#[tokio::test]
async fn a_profile_without_the_exchange_gets_an_empty_report() {
    let c = hx::conn();
    let point = Point::default();
    let report = tick(&hx::ctx(&c, Some(&point as &dyn MeetingPoint), NOW)).await;
    assert!(report.events.is_empty() && report.errors.is_empty());
}

/// The Buyer's claim mined: "complete" once, and the trade is followed a
/// day more, then no longer, by a step that read both chains.
#[tokio::test]
async fn a_completed_trade_is_told_once_and_followed_a_day() {
    let f = fx::trade();
    let c = hx::conn();
    hx::account(&c, &fx::buyer_master());
    let t = committed(&c, Role::Buyer, f.buyer(), 0x11);
    let chains = Chains::new(
        hns_node(NOW, vec![(f.hns_funding.to_hex(), 10), (claim_hex(&f), 11)]),
        blind(),
    );
    // An ended trade is not announced to the counterparty any more.
    let point = Point::default();
    let r = tick(&Ctx {
        relay: Some(&point as &dyn MeetingPoint),
        ..chains.ctx(&c, NOW)
    })
    .await;
    assert!(point.sent.lock().unwrap().is_empty());
    assert_eq!(
        r.events,
        vec![Event::Completed {
            trade_id: t.trade_id.clone()
        }]
    );
    let got = hx::stored(&c, &t.trade_id);
    assert_eq!(got.status, Some(Status::Completed));
    assert_eq!(got.terminal_at, Some(NOW));
    assert_eq!(got.last_error, None);
    assert!(!got.finished);

    let r = tick(&chains.ctx(&c, NOW + 3600)).await;
    assert!(r.events.is_empty(), "{:?}", r.events);
    assert!(!hx::stored(&c, &t.trade_id).finished);

    let later = NOW + FOLLOW_AFTER_END_SECS + 1;
    let r = tick(&chains.ctx(&c, later)).await;
    assert!(r.events.is_empty(), "{:?}", r.events);
    let got = hx::stored(&c, &t.trade_id);
    assert!(got.finished);
    assert_eq!(got.terminal_at, Some(NOW));
}

/// The Buyer's claim seen by the Seller: it claims the BTC with the secret
/// and is told by when the claim must be mined.
#[tokio::test]
async fn the_seller_is_told_the_buyer_revealed_and_claims_the_btc() {
    let f = fx::trade();
    let c = hx::conn();
    hx::account(&c, &fx::seller_master());
    let t = committed(&c, Role::Seller, f.seller(), 0x21);
    let btc = blind();
    let sent = btc.sent.clone();
    let chains = Chains::new(
        hns_node(NOW, vec![(f.hns_funding.to_hex(), 10), (claim_hex(&f), 11)]),
        btc,
    );
    let r = tick(&chains.ctx(&c, NOW)).await;
    assert_eq!(
        r.events,
        vec![Event::Revealed {
            trade_id: t.trade_id.clone(),
            claim_by: f.terms.btc_refund_time,
        }]
    );
    assert_eq!(sent.lock().unwrap().len(), 1, "the BTC claim went out");
    let got = hx::stored(&c, &t.trade_id);
    assert_eq!(got.status, Some(Status::Claiming { rung: 0 }));
    assert_eq!(got.holdings.unwrap().sent.btc_claim_first_at, Some(NOW));
}

/// A claim no source takes is an error on the trade, not a sent claim.
#[tokio::test]
async fn a_btc_claim_no_source_takes_is_reported_on_the_trade() {
    let f = fx::trade();
    let c = hx::conn();
    hx::account(&c, &fx::seller_master());
    let t = committed(&c, Role::Seller, f.seller(), 0x22);
    let chains = Chains::new(
        hns_node(NOW, vec![(f.hns_funding.to_hex(), 10), (claim_hex(&f), 11)]),
        BlindBtc {
            refuse_sends: true,
            ..blind()
        },
    );
    tick(&chains.ctx(&c, NOW)).await;
    let got = hx::stored(&c, &t.trade_id);
    let err = got.last_error.unwrap();
    assert!(
        err.contains("Bitcoin: sending the BtcClaim failed: ")
            && err.contains("the source refused the transaction"),
        "{err}"
    );
    assert_eq!(got.holdings.unwrap().sent.btc_claim_first_at, None);
}

#[tokio::test]
async fn the_sellers_mined_refund_is_told_as_refunded() {
    let f = fx::trade();
    let c = hx::conn();
    hx::account(&c, &fx::seller_master());
    let h = f.seller();
    let refund = h.hns_refund_hex.clone().unwrap();
    let t = committed(&c, Role::Seller, h, 0x31);
    let chains = Chains::new(
        hns_node(NOW, vec![(f.hns_funding.to_hex(), 10), (refund, 11)]),
        blind(),
    );
    let r = tick(&chains.ctx(&c, NOW)).await;
    assert_eq!(
        r.events,
        vec![Event::Refunded {
            trade_id: t.trade_id.clone()
        }]
    );
    assert_eq!(
        hx::stored(&c, &t.trade_id).status,
        Some(Status::Refunded { chain: Chain::Hns })
    );
}

/// A Seller who lost its presigned claims cannot use the revealed secret:
/// the person must look.
#[tokio::test]
async fn a_trade_that_needs_the_person_says_so() {
    let f = fx::trade();
    let c = hx::conn();
    hx::account(&c, &fx::seller_master());
    let mut h = f.seller();
    h.btc_claims.clear();
    let t = committed(&c, Role::Seller, h, 0x41);
    let chains = Chains::new(
        hns_node(NOW, vec![(f.hns_funding.to_hex(), 10), (claim_hex(&f), 11)]),
        blind(),
    );
    let r = tick(&chains.ctx(&c, NOW)).await;
    assert_eq!(
        r.events,
        vec![Event::NeedsAttention {
            trade_id: t.trade_id.clone()
        }]
    );
    assert_eq!(
        hx::stored(&c, &t.trade_id).status,
        Some(Status::NeedsAttention {
            reason: Attention::MissingPresigned,
            chain: Chain::Btc
        })
    );
}

/// A node that cannot be read: the trade says why, and nothing is decided
/// on the HNS chain.
#[tokio::test]
async fn an_unreadable_node_is_reported_on_the_trade() {
    let f = fx::trade();
    let c = hx::conn();
    hx::account(&c, &fx::seller_master());
    let t = committed(&c, Role::Seller, f.seller(), 0x51);
    let chains = Chains::new(MockNodeRpc::new(), blind());
    tick(&chains.ctx(&c, NOW)).await;
    let got = hx::stored(&c, &t.trade_id);
    assert!(got.last_error.unwrap().starts_with("HNS: "));
    assert_eq!(got.status, Some(Status::CannotCheck { chain: Chain::Hns }));
}

#[test]
fn every_event_has_a_title_and_a_line() {
    let id = || "t".to_owned();
    for e in [
        Event::NeedsCommit {
            trade_id: id(),
            deadline: fx::START,
        },
        Event::Revealed {
            trade_id: id(),
            claim_by: fx::START,
        },
        Event::Completed { trade_id: id() },
        Event::Refunded { trade_id: id() },
        Event::NeedsAttention { trade_id: id() },
    ] {
        let (title, body) = event_text(&e);
        assert!(title.starts_with("Exchange: "), "{e:?}");
        assert!(!body.is_empty(), "{e:?}");
    }
    let (_, body) = event_text(&Event::Revealed {
        trade_id: id(),
        claim_by: fx::START,
    });
    assert!(body.contains("must be mined before"), "{body}");
}

// --------------------------------------------------------------- watchtower

#[tokio::test]
async fn committed_trades_are_handed_to_the_watchtower_once() {
    let f = fx::trade();
    let c = hx::conn();
    hx::account(&c, &fx::buyer_master());
    let t = committed(&c, Role::Buyer, f.buyer(), 0x61);
    let mut open = hx::agreed(Role::Buyer, &t.offer, relay_msg::new_relay_key(), &f.terms);
    open.trade_id = hx::trade_id(0x62);
    hx::store_trade(&c, &open);
    let mut negotiating = open.clone();
    negotiating.trade_id = hx::trade_id(0x63);
    negotiating.holdings = None;
    hx::store_trade(&c, &negotiating);
    let tower = Tower::default();
    let ctx = Ctx {
        watchtower: Some(&tower),
        ..hx::ctx(&c, None, NOW)
    };
    tick(&ctx).await;
    tick(&ctx).await;
    let jobs = tower.jobs.lock().unwrap().clone();
    assert_eq!(jobs.len(), 1, "only the committed trade, and once");
    assert_eq!(jobs[0].role, Role::Buyer);
    assert_eq!(hx::stored(&c, &t.trade_id).watchtower, "registered");
    assert_eq!(hx::stored(&c, &open.trade_id).watchtower, "none");
}

#[tokio::test]
async fn a_watchtower_that_refuses_is_recorded_as_failed() {
    let f = fx::trade();
    let c = hx::conn();
    hx::account(&c, &fx::buyer_master());
    let t = committed(&c, Role::Buyer, f.buyer(), 0x64);
    let tower = Tower {
        refuse: true,
        ..Default::default()
    };
    tick(&Ctx {
        watchtower: Some(&tower),
        ..hx::ctx(&c, None, NOW)
    })
    .await;
    assert_eq!(hx::stored(&c, &t.trade_id).watchtower, "failed");
}

// ---------------------------------------------------------------- heartbeat

#[tokio::test]
async fn an_expired_offer_is_withdrawn_not_renewed() {
    let c = hx::conn();
    hx::account(&c, &fx::seller_master());
    let o = hx::offer(Side::Sell);
    store::insert_offer(&c, P, &o, fx::START).unwrap();
    let point = Point::default();
    tick(&hx::ctx(
        &c,
        Some(&point as &dyn MeetingPoint),
        o.signed.offer.expires_at,
    ))
    .await;
    assert!(point.published.lock().unwrap().is_empty());
    assert!(!store::offers(&c, P).unwrap()[0].live);
}

#[tokio::test]
async fn the_heartbeat_renews_only_offers_that_are_due() {
    let c = hx::conn();
    hx::account(&c, &fx::seller_master());
    let due = hx::offer(Side::Sell);
    let fresh = hx::offer(Side::Sell);
    for o in [&due, &fresh] {
        store::insert_offer(&c, P, o, fx::START).unwrap();
    }
    store::set_offer_published(&c, &fresh.id, NOW - 10, None).unwrap();
    let point = Point::default();
    tick(&hx::ctx(&c, Some(&point as &dyn MeetingPoint), NOW)).await;
    assert_eq!(*point.published.lock().unwrap(), vec![due.id.clone()]);
}

#[tokio::test]
async fn a_renewal_the_relay_refuses_is_kept_on_the_offer() {
    let c = hx::conn();
    hx::account(&c, &fx::seller_master());
    let o = hx::offer(Side::Sell);
    store::insert_offer(&c, P, &o, fx::START).unwrap();
    let point = Point {
        fail_publish: true,
        ..Default::default()
    };
    tick(&hx::ctx(&c, Some(&point as &dyn MeetingPoint), NOW)).await;
    let got = store::offers(&c, P).unwrap().remove(0);
    assert!(got.live);
    assert_eq!(
        got.last_error.as_deref(),
        Some("Node RPC error: the relay is down")
    );
}

// ----------------------------------------------- a failing meeting point

/// A committed Buyer still waiting for the Seller, with its BTC lock.
fn announcing_buyer(c: &Connection, n: u8) -> Trade {
    let f = fx::trade();
    let mut t = committed(c, Role::Buyer, f.buyer(), n);
    t.status = Some(Status::AwaitingBtcLock {
        confirmations: 0,
        needed: 1,
    });
    assert!(store::update_trade(c, &mut t, fx::START).unwrap());
    t
}

#[tokio::test]
async fn a_failing_meeting_point_is_reported_and_the_rest_goes_on() {
    let c = hx::conn();
    hx::account(&c, &fx::buyer_master());
    let t = announcing_buyer(&c, 0x71);
    let o = hx::offer(Side::Buy);
    store::insert_offer(&c, P, &o, fx::START).unwrap();
    let point = Point {
        fail_inbox: true,
        fail_send: true,
        ..Default::default()
    };
    let r = tick(&hx::ctx(&c, Some(&point as &dyn MeetingPoint), NOW)).await;
    assert!(
        r.errors
            .iter()
            .any(|e| e.contains("the relay is unreachable")),
        "{:?}",
        r.errors
    );
    assert!(
        r.errors
            .iter()
            .any(|e| e.contains("the relay refused the message")),
        "the re-announcement failed: {:?}",
        r.errors
    );
    assert_eq!(*point.published.lock().unwrap(), vec![o.id.clone()]);
    // The failed announcement is tried again on the next tick.
    let point = Point::default();
    tick(&hx::ctx(&c, Some(&point as &dyn MeetingPoint), NOW + 1)).await;
    let bodies = point.sent_bodies();
    assert!(
        matches!(bodies.as_slice(), [Body::BtcLocked(a)] if a.terms_id == t.terms.as_ref().unwrap().id()),
        "{bodies:?}"
    );
    // Then not again until a period has passed.
    use crate::exchange_io::job::REANNOUNCE_EVERY_SECS;
    for (now, again) in [(NOW + 2, 0), (NOW + 1 + REANNOUNCE_EVERY_SECS, 1)] {
        let point = Point::default();
        tick(&hx::ctx(&c, Some(&point as &dyn MeetingPoint), now)).await;
        assert_eq!(point.sent.lock().unwrap().len(), again, "at {now}");
    }
}

/// A profile with no live offer and no open trade has no inbox to read.
#[tokio::test]
async fn a_profile_with_nothing_open_reads_no_inbox() {
    let c = hx::conn();
    hx::account(&c, &fx::seller_master());
    let o = hx::offer(Side::Sell);
    let stray = hx::envelope(
        &o.relay_key,
        &relay_msg::relay_pubkey_hex(&relay_msg::new_relay_key()),
        &o.id,
        &hx::trade_id(0x01),
        Body::Decline {
            reason: "no".into(),
        },
    );
    let point = Point::with(vec![stray]);
    let r = tick(&hx::ctx(&c, Some(&point as &dyn MeetingPoint), NOW)).await;
    assert!(r.errors.is_empty(), "{:?}", r.errors);
    assert_eq!(point.queue.lock().unwrap().len(), 1, "nothing was read");
}

/// A meeting point that ate the tick's budget on the inboxes gets no
/// renewal, no withdrawal and no announcement in that tick; the store still
/// withdraws a sold offer.
#[tokio::test(start_paused = true)]
async fn a_spent_budget_leaves_the_rest_of_the_meeting_point_for_the_next_tick() {
    use crate::exchange_io::job::MEETING_BUDGET_SECS;
    let c = hx::conn();
    hx::account(&c, &fx::buyer_master());
    announcing_buyer(&c, 0x81);
    let live = hx::offer(Side::Buy);
    let mut sold = hx::offer(Side::Buy);
    sold.total_hns = Some(1);
    // Newest first: the sold offer is reached before the budget check
    // that stops the renewals.
    store::insert_offer(&c, P, &live, fx::START).unwrap();
    store::insert_offer(&c, P, &sold, fx::START + 1).unwrap();
    let point = Point {
        inbox_delay: Some(std::time::Duration::from_secs(MEETING_BUDGET_SECS + 1)),
        ..Default::default()
    };
    tick(&hx::ctx(&c, Some(&point as &dyn MeetingPoint), NOW)).await;
    assert!(point.published.lock().unwrap().is_empty());
    assert!(point.withdrawn.lock().unwrap().is_empty());
    assert!(point.sent.lock().unwrap().is_empty());
    let offers = store::offers(&c, P).unwrap();
    let is_live = |id: &str| offers.iter().find(|o| o.id == id).unwrap().live;
    assert!(is_live(&live.id));
    assert!(!is_live(&sold.id));
}

/// A step that reads both chains moves a trade whose status was terminal
/// back when the chains say otherwise, and clears its end (a reorg).
#[tokio::test]
async fn a_trade_that_reopens_forgets_its_end() {
    let f = fx::trade();
    let c = hx::conn();
    hx::account(&c, &fx::buyer_master());
    let mut t = committed(&c, Role::Buyer, f.buyer(), 0x91);
    t.status = Some(Status::Completed);
    t.terminal_at = Some(fx::START);
    assert!(store::update_trade(&c, &mut t, fx::START).unwrap());
    let chains = Chains::new(hns_node(NOW, vec![(f.hns_funding.to_hex(), 10)]), blind());
    tick(&chains.ctx(&c, NOW)).await;
    let got = hx::stored(&c, &t.trade_id);
    assert!(
        !matches!(got.status, Some(Status::Completed)),
        "{:?}",
        got.status
    );
    assert_eq!(got.terminal_at, None);
}
