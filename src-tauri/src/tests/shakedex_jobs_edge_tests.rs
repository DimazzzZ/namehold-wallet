//! R25/R41 edges of keeping a listing on the market that
//! `shakedex_jobs_tests` leaves out: our own copy served without an
//! `expiresAt`, and someone else's copy met right after our expiry refresh.
//! Same fixture and mocks as `shakedex_jobs_tests`.

use crate::db::queries::{self, MarketStatus};
use crate::tests::learnhns_tests::proof_part;
use crate::tests::shakedex_jobs_tests::{
    copy_mock, keep, listed_on_market, listing, listing_file_market_copy, market, our_copy,
    set_expiry, upload_mock, NOW,
};

/// R41: the market serves our own copy without an `expiresAt` (an offer
/// expiring earlier than ours): it is ours, nothing is uploaded, and no
/// market expiry is recorded, since the copy names none.
#[tokio::test]
async fn our_copy_without_an_expiry_is_kept_and_records_no_expiry() {
    let f = listed_on_market(MarketStatus::Listed);
    let mut theirs: serde_json::Value = serde_json::from_str(&our_copy(&f)).unwrap();
    assert!(theirs
        .as_object_mut()
        .unwrap()
        .remove("expiresAt")
        .is_some());
    let mut s = market().await;
    let get = copy_mock(&mut s, theirs.to_string(), 1).await;
    let (m, _) = upload_mock(&mut s, 0).await;
    keep(&f, &s, NOW).await;
    get.assert_async().await;
    m.assert_async().await;
    let l = listing(&f);
    assert_eq!(l.market_status, Some(MarketStatus::Listed));
    assert_eq!(queries::market_expiry(&f.conn, &l.id).unwrap(), None);
}

/// R25 after a refresh: the expiry was just refreshed and the market serves
/// someone else's copy (another price over our lock): our refreshed file is
/// uploaded over it and the listing stays Listed, with no "replaced"
/// warning: the upload is the refresh's, as it always was.
#[tokio::test]
async fn refreshed_listing_uploads_over_a_foreign_copy_as_listed() {
    let f = listed_on_market(MarketStatus::Listed);
    set_expiry(&f, (NOW + 29 * 86_400) as u64);
    let old = listing(&f).listing_file_json.unwrap();
    let mut theirs: serde_json::Value =
        serde_json::from_str(&listing_file_market_copy(&old)).unwrap();
    theirs["data"][0]["price"] = 1.into();
    let mut s = market().await;
    let get = copy_mock(&mut s, theirs.to_string(), 1).await;
    let (m, seen) = upload_mock(&mut s, 1).await;
    keep(&f, &s, NOW).await;
    get.assert_async().await;
    m.assert_async().await;
    let l = listing(&f);
    assert_ne!(l.listing_file_json.as_deref(), Some(old.as_str()));
    let (_, sent) = proof_part(&seen.lock().unwrap()[0]);
    assert_eq!(sent, our_copy(&f));
    assert_eq!(l.market_status, Some(MarketStatus::Listed));
}
