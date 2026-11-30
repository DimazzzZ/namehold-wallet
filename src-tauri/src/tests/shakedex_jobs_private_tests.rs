//! The job helpers no public path reaches with these inputs: a market copy
//! of another number of steps than one ([`market_copy`] always cuts to one),
//! a stored file that does not read or lacks the sent step, and the early
//! "no verdict" returns on a row without its lock, lock TRANSFER or payment
//! address. Built on `shakedex_jobs_tests`' fixture; the node is
//! `MockNodeRpc`, asked nothing here.

use super::*;
use crate::db::queries::{ListingState, MarketStatus};
use crate::noncustodial::shakedex::listing_file::ListingFile;
use crate::tests::mock_node_rpc::MockNodeRpc;
use crate::tests::shakedex_jobs_tests::{
    file_of, fx, listing, signed_step, txid, Fx, MTP, NET, NOW, PRICE,
};

/// [`fx`]'s listed listing's file, read back.
fn its_file(f: &Fx) -> ListingFile {
    let l = listing(f);
    ListingFile::parse(l.listing_file_json.as_deref().unwrap(), NET).unwrap()
}

/// A file of `f`'s lock holding two Buy Now steps (a lowered price), as a
/// copy [`market_copy`] never makes.
fn two_step_file(f: &Fx) -> ListingFile {
    let lock_time = sell::buy_now_lock_time(MTP);
    let steps = [
        signed_step(&f.key, &f.payment, PRICE, lock_time),
        signed_step(&f.key, &f.payment, PRICE / 2, lock_time + 600),
    ];
    let json = file_of(
        &f.key,
        &f.payment,
        &steps,
        MTP + sell::LISTING_LIFETIME_SECS,
    );
    ListingFile::parse(&json, NET).unwrap()
}

#[test]
fn copy_step_of_one_step_is_its_signature() {
    let f = fx(ListingState::Listed, true);
    let file = its_file(&f);
    assert_eq!(
        copy_step(&file).unwrap(),
        hex::encode(file.steps[0].signature)
    );
}

#[test]
fn copy_step_refuses_a_copy_of_two_steps() {
    let f = fx(ListingState::Listed, true);
    let err = copy_step(&two_step_file(&f)).unwrap_err();
    assert!(err.to_string().contains("exactly one step"), "{err}");
}

#[test]
fn copy_of_two_steps_is_recorded_as_steps_unverified_and_not_sent() {
    let f = fx(ListingState::Listed, true);
    let l = listing(&f);
    let step = step_or_record(&f.conn, &l, &two_step_file(&f), NOW).unwrap();
    assert_eq!(step, None);
    let after = listing(&f);
    assert_eq!(after.market_status, Some(MarketStatus::StepsUnverified));
    assert!(
        after
            .market_error
            .as_deref()
            .is_some_and(|e| e.contains("exactly one step")),
        "{:?}",
        after.market_error
    );
    assert_eq!(after.market_sent_step, None);
}

#[test]
fn copy_of_one_step_is_sent_and_nothing_recorded() {
    let f = fx(ListingState::Listed, true);
    let l = listing(&f);
    let file = its_file(&f);
    let step = step_or_record(&f.conn, &l, &file, NOW).unwrap();
    assert_eq!(step, Some(hex::encode(file.steps[0].signature)));
    assert_eq!(listing(&f).market_status, None);
}

#[test]
fn sent_step_over_a_stored_file_that_does_not_read_is_not_ours() {
    let f = fx(ListingState::Listed, true);
    let file = its_file(&f);
    let mut l = listing(&f);
    l.market_sent_step = Some(hex::encode(file.steps[0].signature));
    assert!(is_our_sent_step(&l, &file, &file, NET));
    l.listing_file_json = Some("{".into());
    assert!(!is_our_sent_step(&l, &file, &file, NET));
    l.listing_file_json = None;
    assert!(!is_our_sent_step(&l, &file, &file, NET));
}

#[test]
fn sent_step_the_stored_file_does_not_hold_is_not_ours() {
    let f = fx(ListingState::Listed, true);
    let file = its_file(&f);
    let mut l = listing(&f);
    // A signature of the lock over another step: never in the stored file.
    l.market_sent_step = Some(hex::encode(
        signed_step(&f.key, &f.payment, PRICE + 1, sell::buy_now_lock_time(MTP)).signature,
    ));
    assert!(!is_our_sent_step(&l, &file, &file, NET));
}

#[tokio::test]
async fn finalize_into_lock_without_a_lock_transfer_is_no_proof() {
    let f = fx(ListingState::Listed, true);
    let mut l = listing(&f);
    l.lock_transfer_txid = None;
    let node = MockNodeRpc::new();
    let lock = (txid("f1"), 0);
    assert!(!finalize_into_lock(&node, NET, &l, &lock, None)
        .await
        .unwrap());
    assert_eq!(node.call_count(), 0);
}

#[tokio::test]
async fn sale_of_a_listing_without_its_lock_is_no_verdict() {
    let f = fx(ListingState::Locking, true);
    let l = listing(&f);
    assert_eq!(l.lock_txid, None);
    let node = MockNodeRpc::new();
    let owner = (txid("e1"), 0);
    let sale = find_sale(&f.conn, &node, NET, &l, &owner).await.unwrap();
    assert_eq!(sale, Sale::None);
    assert_eq!(node.call_count(), 0);
}

#[tokio::test]
async fn purchases_of_a_listing_without_a_payment_address_are_none() {
    let f = fx(ListingState::Listed, true);
    let mut l = listing(&f);
    l.payment_address = None;
    let node = MockNodeRpc::new();
    let owner = (txid("e1"), 0);
    for lock in [None, Some((txid("f1"), 0))] {
        let found = find_purchases(
            &f.conn,
            &node,
            NET,
            &l,
            &owner,
            lock.as_ref().map(|(t, v)| (t.as_str(), *v)),
        )
        .await
        .unwrap();
        assert!(found.is_empty());
    }
    assert_eq!(node.call_count(), 0);
}

#[test]
fn row_without_its_lock_or_file_is_corrupted_for_the_market() {
    let f = fx(ListingState::Listed, true);
    let mut l = listing(&f);
    assert!(row_for_market(&l, NET).is_ok());
    let mut no_file = l.clone();
    no_file.listing_file_json = None;
    let err = row_for_market(&no_file, NET).err().unwrap();
    assert!(err.to_string().contains("no listing file stored"), "{err}");
    l.lock_txid = None;
    let err = row_for_market(&l, NET).err().unwrap();
    assert!(err.to_string().contains("no lock coin stored"), "{err}");
}

#[test]
fn managed_elsewhere_mark_needs_the_rows_lock() {
    let f = fx(ListingState::Listed, true);
    let mut l = listing(&f);
    l.lock_vout = None;
    let err = mark_elsewhere(&f.conn, &l, None, NOW).unwrap_err();
    assert!(err.to_string().contains("no lock coin"), "{err}");
    assert_eq!(listing(&f).managed_elsewhere_at, None);
}
