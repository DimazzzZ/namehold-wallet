//! The trade engine at its edges: a corrupted record, a half-held Buyer, a
//! claim that cannot be finished, spends still in the mempool, deadlines
//! hit exactly, and every refusal of `seller_may_commit`. Like
//! `exchange_engine_tests`, every case runs the real engine on holdings the
//! real Commit code signed (`exchange_fixture`).

use bitcoin::consensus::validation::verify_transaction;

use super::exchange_fixture::{self as fx, Trade, START};
use crate::noncustodial::exchange::btc_htlc;
use crate::noncustodial::exchange::engine::{
    self, Action, Attention, Chain, Holdings, LockRef, SpendKind, Status, Step,
};
use crate::noncustodial::exchange::hns_htlc;
use crate::noncustodial::exchange::watch::WatchJob;
use crate::noncustodial::tx::Transaction;

fn run(
    h: &Holdings,
    hns: Option<&engine::HnsSeen>,
    btc: Option<&engine::BtcSeen>,
    now: u64,
) -> Step {
    engine::step(h, hns, btc, now, &fx::policy())
}

fn only_action(s: &Step) -> &Action {
    assert_eq!(s.actions.len(), 1, "{:?}", s);
    &s.actions[0]
}

fn hns_tx(a: &Action, kind: SpendKind) -> Transaction {
    match a {
        Action::SendHns { kind: k, tx_hex } if *k == kind => {
            Transaction::decode(&hex::decode(tx_hex).unwrap()).unwrap()
        }
        other => panic!("expected {kind:?} on HNS, got {other:?}"),
    }
}

fn btc_tx(a: &Action, kind: SpendKind) -> bitcoin::Transaction {
    match a {
        Action::SendBtc {
            kind: k, tx_hex, ..
        } if *k == kind => btc_htlc::decode(tx_hex).unwrap(),
        other => panic!("expected {kind:?} on BTC, got {other:?}"),
    }
}

fn core_ok(t: &Trade, tx: &bitcoin::Transaction) {
    let out = t.btc_lock_txout();
    verify_transaction(tx, |_| Some(out.clone())).unwrap();
}

fn hns_open(t: &Trade) -> u64 {
    hns_htlc::time_lock_secs(t.terms.hns_params().unwrap().refund_lock_time).unwrap() + 1
}

fn btc_open(t: &Trade) -> u64 {
    t.terms.btc_refund_time + 1
}

const MISSING_HNS: Status = Status::NeedsAttention {
    reason: Attention::MissingPresigned,
    chain: Chain::Hns,
};

const MISSING_BTC: Status = Status::NeedsAttention {
    reason: Attention::MissingPresigned,
    chain: Chain::Btc,
};

// ------------------------------------------------- A corrupted record

#[test]
fn terms_whose_locks_cannot_be_rebuilt_need_attention_on_both_sides() {
    let t = fx::trade();
    for mut h in [t.buyer(), t.seller()] {
        h.terms.hash = "zz".repeat(32);
        let s = run(
            &h,
            Some(&t.hns_locked(START, 5)),
            Some(&t.btc_locked(START, 5)),
            START + 60,
        );
        assert_eq!(s.status, MISSING_HNS, "{:?}", h.role);
        assert!(s.actions.is_empty());
    }
}

// ---------------------------------------------------------------- Buyer

#[test]
fn a_buyer_with_a_secret_but_no_claim_or_the_reverse_needs_attention() {
    let t = fx::trade();
    let mut no_claim = t.buyer();
    no_claim.hns_claim = None;
    let mut no_secret = t.buyer();
    no_secret.secret = None;
    for h in [no_claim, no_secret] {
        let s = run(
            &h,
            Some(&t.hns_locked(START + 60, 5)),
            Some(&t.btc_locked(START + 60, 5)),
            START + 60,
        );
        assert_eq!(s.status, MISSING_HNS);
        assert!(s.actions.is_empty(), "nothing is sent half-held");
    }
}

#[test]
fn a_reveal_whose_claim_cannot_be_finished_is_never_sent() {
    let t = fx::trade();
    // A secret that does not open the lock: `finish` refuses it.
    let mut wrong_secret = t.buyer();
    wrong_secret.secret = Some([9u8; 32]);
    // A lock whose outpoint is not hex cannot be spent either.
    let mut bad_lock = t.hns_locked(START + 60, 5);
    bad_lock.lock.as_mut().unwrap().outpoint = LockRef {
        txid: "not hex".into(),
        vout: 0,
    };
    for (h, hns) in [
        (wrong_secret, t.hns_locked(START + 60, 5)),
        (t.buyer(), bad_lock),
    ] {
        let s = run(&h, Some(&hns), Some(&t.btc_locked(START, 5)), START + 60);
        assert_eq!(
            s.status,
            Status::AwaitingHnsLock {
                confirmations: 5,
                needed: t.terms.hns_confirmations
            }
        );
        assert!(s.actions.is_empty(), "{s:?}");
    }
}

#[test]
fn a_buyer_whose_refund_is_in_the_mempool_keeps_sending_it() {
    let t = fx::trade();
    let now = btc_open(&t);
    let s = run(
        &t.buyer(),
        Some(&Trade::hns_empty(now)),
        Some(&t.btc_spent(now, 0, false)),
        now,
    );
    assert_eq!(s.status, Status::Refunding { chain: Chain::Btc });
    core_ok(&t, &btc_tx(only_action(&s), SpendKind::BtcRefund));
}

#[test]
fn a_sent_claim_is_sent_again_past_the_reveal_deadline_and_never_refunded_without_a_lock() {
    let t = fx::trade();
    let mut h = t.buyer();
    h.sent.hns_claim_at = Some(START + 600);
    // Exactly at the reveal deadline no new reveal starts, but the one out
    // already is sent again.
    let at = t.terms.reveal_deadline;
    let s = run(
        &h,
        Some(&t.hns_locked(START + 600, 5)),
        Some(&t.btc_locked(START + 600, 5)),
        at,
    );
    assert_eq!(s.status, Status::Revealing);
    let tx = hns_tx(only_action(&s), SpendKind::HnsClaim);
    assert_eq!(tx.inputs.len(), 1);
    // The lock vanished (a reorg?): wait, never refund, even once the BTC
    // refund time is open.
    let s = run(
        &h,
        Some(&Trade::hns_empty(btc_open(&t))),
        Some(&t.btc_locked(btc_open(&t), 5)),
        btc_open(&t),
    );
    assert_eq!(s.status, Status::Revealing);
    assert!(s.actions.is_empty());
}

#[test]
fn the_buyer_reveals_one_second_before_the_reveal_deadline_and_not_at_it() {
    let t = fx::trade();
    let hns = t.hns_locked(START + 600, 5);
    let btc = t.btc_locked(START + 600, 5);
    let before = run(
        &t.buyer(),
        Some(&hns),
        Some(&btc),
        t.terms.reveal_deadline - 1,
    );
    assert_eq!(before.status, Status::Revealing);
    hns_tx(only_action(&before), SpendKind::HnsClaim);
    let at = run(&t.buyer(), Some(&hns), Some(&btc), t.terms.reveal_deadline);
    assert_eq!(
        at.status,
        Status::AwaitingRefund {
            chain: Chain::Btc,
            opens_at: t.terms.btc_refund_time
        }
    );
    assert!(at.actions.is_empty());
}

#[test]
fn a_buyer_waiting_for_btc_confirmations_sends_its_funding_only_while_unconfirmed() {
    let t = fx::trade();
    let mut h = t.buyer();
    h.terms.btc_confirmations = 3;
    let hns = Trade::hns_empty(START + 60);
    // Seen once, two to go: nothing to resend.
    let s = run(&h, Some(&hns), Some(&t.btc_locked(START, 1)), START + 60);
    assert_eq!(
        s.status,
        Status::AwaitingBtcLock {
            confirmations: 1,
            needed: 3
        }
    );
    assert!(s.actions.is_empty());
    // A watchtower holds no funding to resend.
    let w = WatchJob::from_holdings(&t.buyer()).holdings(Default::default());
    let s = run(&w, Some(&hns), Some(&t.btc_locked(START, 0)), START + 60);
    assert_eq!(
        s.status,
        Status::AwaitingBtcLock {
            confirmations: 0,
            needed: t.terms.btc_confirmations
        }
    );
    assert!(s.actions.is_empty());
}

#[test]
fn a_seller_refund_seen_without_the_bitcoin_chain_cannot_be_checked() {
    let t = fx::trade();
    let s = run(
        &t.buyer(),
        Some(&t.hns_refunded(hns_open(&t), 1)),
        None,
        hns_open(&t),
    );
    assert_eq!(s.status, Status::CannotCheck { chain: Chain::Btc });
    assert!(s.actions.is_empty());
}

#[test]
fn a_buyer_past_the_sellers_deadline_with_no_lock_refunds_only_once_open() {
    let t = fx::trade();
    let late = t.terms.seller_fund_deadline + 1;
    let s = run(
        &t.buyer(),
        Some(&Trade::hns_empty(late)),
        Some(&t.btc_locked(late, 5)),
        late,
    );
    assert_eq!(
        s.status,
        Status::AwaitingRefund {
            chain: Chain::Btc,
            opens_at: t.terms.btc_refund_time
        }
    );
    // At the deadline itself the Seller may still lock.
    let at = t.terms.seller_fund_deadline;
    let s = run(
        &t.buyer(),
        Some(&Trade::hns_empty(at)),
        Some(&t.btc_locked(at, 5)),
        at,
    );
    assert_eq!(
        s.status,
        Status::AwaitingSellerCommit {
            deadline: t.terms.seller_fund_deadline
        }
    );
}

// ------------------------------------------------- seller_may_commit

#[test]
fn seller_may_commit_refuses_every_unsafe_case() {
    let t = fx::trade();
    let mut seller = t.seller();
    seller.committed = false;
    let ok = t.btc_locked(START, t.terms.btc_confirmations);
    let deadline = t.terms.seller_fund_deadline;
    // The deadline itself is still in time.
    assert_eq!(
        engine::seller_may_commit(&seller, Some(&ok), deadline),
        Ok(())
    );

    let mut wrong_value = ok.clone();
    wrong_value.lock.as_mut().unwrap().matches = false;
    let spent = t.btc_spent(START, 1, false);
    let mut unconfirmed = t.btc_locked(START, 0);
    let empty = Trade::btc_empty(START);
    let mut buyer = t.buyer();
    buyer.committed = false;
    let cases: Vec<(&Holdings, Option<&engine::BtcSeen>, u64, &str)> = vec![
        (&buyer, Some(&ok), START, "only the Seller"),
        (&t.seller.holdings, Some(&ok), START, "already locked"),
        (&seller, Some(&ok), deadline + 1, "is over"),
        (&seller, None, START, "could not be checked"),
        (&seller, Some(&empty), START, "not locked yet"),
        (&seller, Some(&wrong_value), START, "does not match"),
        (&seller, Some(&spent), START, "already spent"),
        (&seller, Some(&unconfirmed), START, "confirmations"),
    ];
    for (h, btc, now, want) in cases {
        let e = engine::seller_may_commit(h, btc, now).unwrap_err();
        assert!(e.contains(want), "{e} / {want}");
    }
    // The terms' count, not one more.
    unconfirmed.lock.as_mut().unwrap().confirmations = t.terms.btc_confirmations;
    assert_eq!(
        engine::seller_may_commit(&seller, Some(&unconfirmed), START),
        Ok(())
    );
}

// --------------------------------------------------------------- Seller

fn seller_uncommitted(t: &Trade) -> Holdings {
    let mut h = t.seller();
    h.committed = false;
    h
}

#[test]
fn an_uncommitted_seller_without_the_bitcoin_chain_waits_then_expires() {
    let t = fx::trade();
    let h = seller_uncommitted(&t);
    let at = t.terms.seller_fund_deadline;
    assert_eq!(
        run(&h, None, None, at).status,
        Status::CannotCheck { chain: Chain::Btc }
    );
    assert_eq!(run(&h, None, None, at + 1).status, Status::Expired);
}

#[test]
fn an_uncommitted_seller_waits_for_the_btc_locks_confirmations() {
    let t = fx::trade();
    let mut h = seller_uncommitted(&t);
    h.terms.btc_confirmations = 2;
    let s = run(&h, None, Some(&t.btc_locked(START, 1)), START + 60);
    assert_eq!(
        s.status,
        Status::AwaitingBtcLock {
            confirmations: 1,
            needed: 2
        }
    );
    assert!(s.actions.is_empty());
}

#[test]
fn a_seller_without_its_btc_claims_needs_attention_once_the_secret_is_public() {
    let t = fx::trade();
    let mut h = t.seller();
    h.btc_claims.clear();
    let s = run(
        &h,
        Some(&t.hns_claimed(START + 900, 1)),
        Some(&t.btc_locked(START, 1)),
        START + 900,
    );
    assert_eq!(s.status, MISSING_BTC);
    assert!(s.actions.is_empty());
}

#[test]
fn a_seller_whose_presigned_claim_is_not_a_claim_needs_attention() {
    let t = fx::trade();
    let mut h = t.seller();
    // A refund in the claim's place: `finish_claim` refuses it.
    for c in &mut h.btc_claims {
        c.tx_hex = t.buyer.btc_refunds[0].tx_hex.clone();
    }
    let s = run(
        &h,
        Some(&t.hns_claimed(START + 900, 1)),
        Some(&t.btc_locked(START, 1)),
        START + 900,
    );
    assert_eq!(s.status, MISSING_BTC);
    assert!(s.actions.is_empty());
}

#[test]
fn a_sellers_hns_refund_in_the_mempool_is_sent_again() {
    let t = fx::trade();
    let s = run(
        &t.seller(),
        Some(&t.hns_refunded(hns_open(&t), 0)),
        Some(&t.btc_locked(hns_open(&t), 5)),
        hns_open(&t),
    );
    assert_eq!(s.status, Status::Refunding { chain: Chain::Hns });
    let tx = hns_tx(only_action(&s), SpendKind::HnsRefund);
    assert_eq!(
        Some(tx.to_hex()),
        t.seller.holdings.hns_refund_hex,
        "the presigned refund, unchanged"
    );
    // A watchtower without the refund has nothing to send.
    let mut h = t.seller();
    h.hns_refund_hex = None;
    let s = run(
        &h,
        Some(&t.hns_refunded(hns_open(&t), 0)),
        Some(&t.btc_locked(hns_open(&t), 5)),
        hns_open(&t),
    );
    assert_eq!(s.status, Status::Refunding { chain: Chain::Hns });
    assert!(s.actions.is_empty());
}

#[test]
fn a_seller_without_its_hns_refund_needs_attention_once_the_refund_opens() {
    let t = fx::trade();
    let mut h = t.seller();
    h.hns_refund_hex = None;
    let s = run(
        &h,
        Some(&t.hns_locked(hns_open(&t), 5)),
        Some(&t.btc_locked(hns_open(&t), 5)),
        hns_open(&t),
    );
    assert_eq!(s.status, MISSING_HNS);
    assert!(s.actions.is_empty());
}

#[test]
fn the_hns_refund_opens_strictly_after_its_time_lock() {
    let t = fx::trade();
    let lock = t.terms.hns_params().unwrap().refund_lock_time;
    let opens = hns_htlc::time_lock_secs(lock).unwrap();
    // A median time equal to the lock is not past it: the Seller waits.
    let s = run(
        &t.seller(),
        Some(&t.hns_locked(opens, 5)),
        Some(&t.btc_locked(opens, 5)),
        opens,
    );
    assert!(s.actions.is_empty(), "{s:?}");
    let s = run(
        &t.seller(),
        Some(&t.hns_locked(opens + 1, 5)),
        Some(&t.btc_locked(opens + 1, 5)),
        opens + 1,
    );
    assert_eq!(s.status, Status::Refunding { chain: Chain::Hns });
}

#[test]
fn an_uncommitted_seller_never_commits_on_a_spent_btc_lock() {
    let t = fx::trade();
    let s = run(
        &seller_uncommitted(&t),
        None,
        Some(&t.btc_spent(START, 1, false)),
        START + 60,
    );
    assert_eq!(s.status, Status::Expired);
    assert!(s.actions.is_empty());
}

// ------------------------------------------- Secrets already public

#[test]
fn a_buyer_claims_its_own_lock_when_the_secret_is_public_from_another_coin() {
    // Review C1 from the Buyer's side: a claim of another coin at the lock's
    // script made the secret public while its own lock is still unspent.
    let t = fx::trade();
    let mut v = t.hns_locked(START + 900, 5);
    v.revealed = Some(t.secret());
    let s = run(
        &t.buyer(),
        Some(&v),
        Some(&t.btc_locked(START, 5)),
        START + 900,
    );
    assert_eq!(s.status, Status::Revealing);
    let tx = hns_tx(only_action(&s), SpendKind::HnsClaim);
    assert_eq!(tx.inputs[0].witness[1], t.secret().to_vec());
}

#[test]
fn a_claim_in_the_mempool_is_sent_again_only_by_a_buyer_who_can_finish_it() {
    let t = fx::trade();
    let hns = t.hns_claimed(START + 900, 0);
    let btc = t.btc_locked(START, 5);
    let s = run(&t.buyer(), Some(&hns), Some(&btc), START + 900);
    assert_eq!(s.status, Status::Revealing);
    hns_tx(only_action(&s), SpendKind::HnsClaim);
    // Without the claim (a watchtower), without the secret, or with terms of
    // a network the claim cannot be built for: the status, nothing to send.
    let watchtower = WatchJob::from_holdings(&t.buyer()).holdings(Default::default());
    let mut no_secret = t.buyer();
    no_secret.secret = None;
    let mut odd_network = t.buyer();
    odd_network.terms.network = "dogecoin".into();
    for h in [watchtower, no_secret, odd_network] {
        let s = run(&h, Some(&hns), Some(&btc), START + 900);
        assert_eq!(s.status, Status::Revealing);
        assert!(s.actions.is_empty(), "{s:?}");
    }
}
