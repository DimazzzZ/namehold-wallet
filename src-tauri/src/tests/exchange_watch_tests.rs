//! A watchtower's job refuses every shape but the one its role holds
//! (spec R13): what is missing, what is not a spend of the terms' locks,
//! what is not signed by the lock's key, and terms whose times are not the
//! network's windows. Jobs are built from a real trade (`exchange_fixture`).

use super::exchange_fixture::{self as fx, START};
use crate::noncustodial::exchange::btc_htlc;
use crate::noncustodial::exchange::engine::LockRef;
use crate::noncustodial::exchange::watch::WatchJob;
use crate::noncustodial::tx::Transaction;

fn refused(job: &WatchJob) -> String {
    job.check().unwrap_err().to_string()
}

/// The Seller's job with its HNS refund changed by `f`.
fn with_hns_refund(f: impl Fn(&mut Transaction)) -> WatchJob {
    let t = fx::trade();
    let mut job = WatchJob::from_holdings(&t.seller());
    let raw = hex::decode(job.hns_refund_hex.as_ref().unwrap()).unwrap();
    let mut tx = Transaction::decode(&raw).unwrap();
    f(&mut tx);
    job.hns_refund_hex = Some(tx.to_hex());
    job
}

#[test]
fn a_buyers_job_without_its_refunds_or_its_lock_is_refused() {
    let t = fx::trade();
    let mut no_refunds = WatchJob::from_holdings(&t.buyer());
    no_refunds.btc_refunds.clear();
    let mut no_lock = WatchJob::from_holdings(&t.buyer());
    no_lock.btc_lock = None;
    for job in [no_refunds, no_lock] {
        assert!(refused(&job).contains("holds the BTC lock and its refunds"));
    }
    let mut with_hns = WatchJob::from_holdings(&t.buyer());
    with_hns.hns_refund_hex = t.seller.holdings.hns_refund_hex.clone();
    assert!(refused(&with_hns).contains("holds only BTC refunds"));
}

#[test]
fn a_buyers_refund_of_another_coin_is_refused() {
    // Signed by the right key, but the job names another BTC lock coin.
    let t = fx::trade();
    let mut job = WatchJob::from_holdings(&t.buyer());
    let lock = job.btc_lock.as_mut().unwrap();
    lock.vout += 1;
    assert!(refused(&job).contains("not signed by the lock's refund key"));
}

#[test]
fn a_sellers_job_without_its_hns_refund_or_its_btc_lock_is_refused() {
    let t = fx::trade();
    let mut no_refund = WatchJob::from_holdings(&t.seller());
    no_refund.hns_refund_hex = None;
    assert!(refused(&no_refund).contains("holds the HNS refund"));
    let mut with_btc_refunds = WatchJob::from_holdings(&t.seller());
    with_btc_refunds.btc_refunds = t.buyer.btc_refunds.clone();
    assert!(refused(&with_btc_refunds).contains("the HNS refund and the BTC claims"));
    let mut no_lock = WatchJob::from_holdings(&t.seller());
    no_lock.btc_lock = None;
    assert!(refused(&no_lock).contains("names the BTC lock it claims"));
}

#[test]
fn a_sellers_hns_refund_that_is_not_hex_or_not_a_transaction_is_refused() {
    let t = fx::trade();
    let mut job = WatchJob::from_holdings(&t.seller());
    job.hns_refund_hex = Some("zz".into());
    assert!(refused(&job).contains("not hex"));
    job.hns_refund_hex = Some("00".into());
    assert!(job.check().is_err());
}

#[test]
fn a_sellers_hns_refund_with_a_broken_or_missing_signature_is_refused() {
    let flipped = with_hns_refund(|tx| tx.inputs[0].witness[0][10] ^= 1);
    let short = with_hns_refund(|tx| {
        tx.inputs[0].witness[0].pop();
    });
    let early = with_hns_refund(|tx| tx.locktime -= 1);
    for job in [flipped, short, early] {
        assert!(
            refused(&job).contains("not signed by the lock's refund key"),
            "{}",
            refused(&job)
        );
    }
}

#[test]
fn a_sellers_hns_refund_with_a_claims_witness_is_refused() {
    let job = with_hns_refund(|tx| tx.inputs[0].witness[1] = vec![1]);
    assert!(refused(&job).contains("not a refund of the HNS lock"));
}

#[test]
fn a_btc_claim_that_carries_a_secret_or_another_shape_is_refused() {
    // A job holds claims with the secret slot empty: one already filled is
    // not what a Seller registers (and would not come from its Commit).
    let t = fx::trade();
    let bp = t.terms.btc_params().unwrap();
    let mut filled = WatchJob::from_holdings(&t.seller());
    let tx = btc_htlc::finish_claim(&filled.btc_claims[0], &bp, &t.secret()).unwrap();
    filled.btc_claims[0].tx_hex = btc_htlc::encode_tx(&tx);
    assert!(refused(&filled).contains("empty secret slot"));
    // A refund in a claim's place.
    let mut refund = WatchJob::from_holdings(&t.seller());
    refund.btc_claims[0].tx_hex = t.buyer.btc_refunds[0].tx_hex.clone();
    assert!(refused(&refund).contains("empty secret slot"));
    // Not a transaction at all.
    let mut junk = WatchJob::from_holdings(&t.seller());
    junk.btc_claims[0].tx_hex = "zz".into();
    assert!(junk.check().is_err());
}

#[test]
fn a_btc_claim_of_another_coin_is_refused() {
    let t = fx::trade();
    let mut job = WatchJob::from_holdings(&t.seller());
    job.btc_lock = Some(LockRef {
        txid: "00".repeat(32),
        vout: 0,
    });
    assert!(refused(&job).contains("not signed by the lock's claim key"));
}

#[test]
fn a_job_whose_times_are_not_the_networks_windows_is_refused_when_fresh_is_checked() {
    // Times that the lock scripts do not use pass `check`, but not
    // `check_fresh`.
    let t = fx::trade();
    let mut job = WatchJob::from_holdings(&t.buyer());
    job.terms.buyer_fund_deadline += 1;
    job.check().unwrap();
    let e = job.check_fresh(START).unwrap_err().to_string();
    assert!(e.contains("not the network's windows"), "{e}");
}

#[test]
fn a_job_whose_terms_cannot_make_the_locks_is_refused() {
    let t = fx::trade();
    let mut bad_hns = WatchJob::from_holdings(&t.seller());
    bad_hns.terms.buyer_hns_claim_pubkey = "05".repeat(33);
    let mut bad_btc = WatchJob::from_holdings(&t.buyer());
    bad_btc.terms.seller_btc_claim_pubkey = "05".repeat(33);
    for job in [bad_hns, bad_btc] {
        assert!(job.check().is_err());
        assert!(job.check_fresh(START).is_err(), "check_fresh checks too");
    }
}

#[test]
fn a_job_of_a_network_the_watchtower_does_not_know_is_not_fresh() {
    // The lock scripts do not name the network, so `check` passes; the
    // windows to check freshness against do.
    let t = fx::trade();
    let mut job = WatchJob::from_holdings(&t.buyer());
    job.terms.network = "dogecoin".into();
    job.check().unwrap();
    assert!(job
        .check_fresh(START)
        .unwrap_err()
        .to_string()
        .contains("unknown network"));
}

#[test]
fn a_fresh_jobs_window_ends_exactly_at_its_lifetime() {
    let t = fx::trade();
    let job = WatchJob::from_holdings(&t.seller());
    let p = fx::policy();
    let life = p.hns_refund_after + p.btc_refund_after_hns + 24 * 3600;
    job.check_fresh(START + life).unwrap();
    assert!(job.check_fresh(START + life + 1).is_err());
    job.check_fresh(START - p.clock_skew).unwrap();
    assert!(job.check_fresh(START - p.clock_skew - 1).is_err());
}
