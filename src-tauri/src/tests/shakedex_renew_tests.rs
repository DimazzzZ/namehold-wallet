//! Renewing a listing's market expiry (`commands::shakedex::renew_on_market`):
//! every refusal before anything is signed, and every market reply after.
//! The fixtures are `shakedex_jobs_tests`' (a Listed listing the market took,
//! LearnHNS Market a mockito server answering in its own shapes).

use mockito::ServerGuard;
use tauri::Manager;

use crate::db::queries::{ListingState, MarketStatus};
use crate::error::AppError;
use crate::noncustodial::hd::{self, ExtendedPrivKey};
use crate::tests::learnhns_tests::{recording, PROOF_NOT_FOUND};
use crate::tests::shakedex_cmd_tests::PROFILE;
use crate::tests::shakedex_jobs_tests::{
    copy_expiring, copy_mock, fx, listed_on_market, market, our_copy, renew, renew_app, Fx, NAME,
    NET, NOW,
};

/// The market's renew endpoint for NAME, answering `status` with `reply`,
/// expected to be hit `hits` times.
async fn renew_mock(
    s: &mut ServerGuard,
    status: usize,
    reply: &'static str,
    hits: usize,
) -> mockito::Mock {
    let (m, _) = recording(
        s.mock("POST", format!("/api/v2/listings/{NAME}/renew").as_str()),
        status,
        reply,
    );
    m.expect(hits).create_async().await
}

/// A copy the market serves ten days before its end: a renewal extends it.
fn short_copy(f: &Fx) -> String {
    copy_expiring(f, (NOW + 10 * 86_400) as u64)
}

fn text(r: Result<crate::commands::shakedex::ListingSummary, AppError>) -> String {
    r.expect_err("the renewal is refused").to_string()
}

/// Only a Listed listing on the market is renewed there: one not published,
/// or not Listed, is refused before the market is asked anything.
#[tokio::test]
async fn only_a_listed_published_listing_is_renewed() {
    for (state, publish) in [
        (ListingState::Listed, false),
        (ListingState::Cancelling, true),
    ] {
        let f = fx(state, publish);
        let mut s = market().await;
        let get = copy_mock(&mut s, our_copy(&f), 0).await;
        let post = renew_mock(&mut s, 200, "{}", 0).await;
        let app = renew_app(f, true);
        let err = text(renew(&app, &s).await);
        assert!(err.contains("only a listing on LearnHNS Market"), "{err}");
        get.assert_async().await;
        post.assert_async().await;
    }
}

/// A listing managed from another device is renewed there, not here.
#[tokio::test]
async fn a_listing_managed_elsewhere_is_not_renewed_here() {
    let f = listed_on_market(MarketStatus::Listed);
    f.conn
        .execute(
            "UPDATE shakedex_listings SET managed_elsewhere_at = '2026-11-01T00:00:00Z'",
            [],
        )
        .unwrap();
    let mut s = market().await;
    let get = copy_mock(&mut s, our_copy(&f), 0).await;
    let app = renew_app(f, true);
    let err = text(renew(&app, &s).await);
    assert!(err.contains("managed from another device"), "{err}");
    get.assert_async().await;
}

/// Before the market is asked: a listing this profile does not have is "not
/// found", a row without its lock coin is a corrupted row, and a clock
/// before 1970 renews nothing.
#[tokio::test]
async fn renewing_refuses_before_the_market_is_asked() {
    use crate::commands::shakedex::{renew_on_market, software_writer_ctx};
    use crate::tests::shakedex_jobs_tests::client;
    let f = listed_on_market(MarketStatus::Listed);
    let mut s = market().await;
    let get = copy_mock(&mut s, our_copy(&f), 0).await;
    let app = renew_app(f, true);
    let state = app.state::<crate::AppState>();
    let ctx = software_writer_ctx(&state).unwrap();
    let e = renew_on_market(&state, &ctx, &client(&s), "nope", NOW)
        .await
        .unwrap_err();
    assert!(
        matches!(&e, AppError::NotFound(m) if m == "listing nope"),
        "{e:?}"
    );
    get.assert_async().await;

    let f = listed_on_market(MarketStatus::Listed);
    f.conn
        .execute("UPDATE shakedex_listings SET lock_txid = NULL", [])
        .unwrap();
    let mut s = market().await;
    let get = copy_mock(&mut s, our_copy(&f), 0).await;
    let app = renew_app(f, true);
    let e = text(renew(&app, &s).await);
    assert!(e.contains("corrupted listing"), "{e}");
    get.assert_async().await;

    let f = listed_on_market(MarketStatus::Listed);
    let mut s = market().await;
    let _get = copy_mock(&mut s, short_copy(&f), 1).await;
    let post = renew_mock(&mut s, 200, "{}", 0).await;
    let app = renew_app(f, true);
    let state = app.state::<crate::AppState>();
    let ctx = software_writer_ctx(&state).unwrap();
    let e = renew_on_market(&state, &ctx, &client(&s), "l1", -1)
        .await
        .unwrap_err();
    assert!(
        matches!(&e, AppError::Other(m) if m == "clock before 1970"),
        "{e:?}"
    );
    post.assert_async().await;
}

/// The market's own 404 for the name: nothing to renew, nothing sent.
#[tokio::test]
async fn a_name_the_market_no_longer_lists_is_not_renewed() {
    let f = listed_on_market(MarketStatus::Listed);
    let mut s = market().await;
    let _get = s
        .mock("GET", format!("/listing/{NAME}/proof.json").as_str())
        .with_status(404)
        .with_body(PROOF_NOT_FOUND)
        .create_async()
        .await;
    let post = renew_mock(&mut s, 200, "{}", 0).await;
    let app = renew_app(f, true);
    let err = renew(&app, &s).await.unwrap_err();
    assert!(matches!(err, AppError::InvalidInput(_)), "{err:?}");
    assert!(err.to_string().contains("doesn't list this name"), "{err}");
    post.assert_async().await;
}

/// A market that does not answer the copy read is said so, and nothing is
/// sent.
#[tokio::test]
async fn no_answer_to_the_copy_read_is_said_so() {
    let f = listed_on_market(MarketStatus::Listed);
    let mut s = market().await;
    let _get = s
        .mock("GET", format!("/listing/{NAME}/proof.json").as_str())
        .with_status(502)
        .with_body("bad gateway")
        .create_async()
        .await;
    let post = renew_mock(&mut s, 200, "{}", 0).await;
    let app = renew_app(f, true);
    let err = renew(&app, &s).await.unwrap_err();
    assert!(matches!(err, AppError::Other(_)), "{err:?}");
    assert!(
        err.to_string().contains("no answer from LearnHNS Market"),
        "{err}"
    );
    post.assert_async().await;
}

/// The market's copy without an expiry has nothing to renew.
#[tokio::test]
async fn a_copy_without_an_expiry_is_not_renewed() {
    let f = listed_on_market(MarketStatus::Listed);
    let mut copy: serde_json::Value = serde_json::from_str(&our_copy(&f)).unwrap();
    copy.as_object_mut().unwrap().remove("expiresAt");
    let mut s = market().await;
    let _get = copy_mock(&mut s, copy.to_string(), 1).await;
    let post = renew_mock(&mut s, 200, "{}", 0).await;
    let app = renew_app(f, true);
    let err = text(renew(&app, &s).await);
    assert!(err.contains("has no expiry"), "{err}");
    post.assert_async().await;
}

/// A copy that already runs as long as a renewal could make it is refused
/// in its own words, before anything is signed.
#[tokio::test]
async fn a_copy_already_as_late_as_a_renewal_is_refused_in_its_words() {
    let f = listed_on_market(MarketStatus::Listed);
    let late = NOW as u64 + crate::commands::shakedex::RENEWAL_LIFETIME_SECS;
    let mut s = market().await;
    let _get = copy_mock(&mut s, copy_expiring(&f, late), 1).await;
    let post = renew_mock(&mut s, 200, "{}", 0).await;
    let app = renew_app(f, true);
    let err = text(renew(&app, &s).await);
    assert!(err.contains("already runs as long"), "{err}");
    post.assert_async().await;
}

/// A session whose seed derives another lock key for the name than the
/// listing's signs nothing.
#[tokio::test]
async fn another_seeds_lock_key_signs_nothing() {
    let f = listed_on_market(MarketStatus::Listed);
    let mut s = market().await;
    let _get = copy_mock(&mut s, short_copy(&f), 1).await;
    let post = renew_mock(&mut s, 200, "{}", 0).await;
    let app = renew_app(f, false);
    let other = hd::seed_from_mnemonic(
        "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon \
         abandon about",
        "",
    )
    .unwrap();
    *app.state::<crate::AppState>().signer.lock().unwrap() =
        Some(crate::noncustodial::session::SignerSession::unlock(
            PROFILE.into(),
            NET,
            ExtendedPrivKey::from_seed(&other).unwrap(),
            600_000,
        ));
    let err = text(renew(&app, &s).await);
    assert_eq!(
        err,
        format!(
            "Invalid input: {}",
            crate::noncustodial::shakedex::sell::LISTING_KEY_MISMATCH
        )
    );
    post.assert_async().await;
}

/// The market's refusal is the user's error with its words and status; a
/// reply that cannot be read, and one that names an expiry past what is
/// stored, are "no answer" and "out of range". None of them is recorded.
#[tokio::test]
async fn market_replies_other_than_accepted_record_nothing() {
    let cases: [(usize, &'static str, &str); 3] = [
        (
            400,
            r#"{"error":"previousExpiresAt does not match"}"#,
            "LearnHNS Market refused the renewal: previousExpiresAt does not match (HTTP 400)",
        ),
        (500, "oops", "no answer from LearnHNS Market"),
        (
            200,
            r#"{"success":true,"expiresAt":18446744073709551615,"renewed":true}"#,
            "the market's expiry is out of range",
        ),
    ];
    for (status, reply, want) in cases {
        let f = listed_on_market(MarketStatus::Listed);
        let mut s = market().await;
        let _get = copy_mock(&mut s, short_copy(&f), 1).await;
        let post = renew_mock(&mut s, status, reply, 1).await;
        let app = renew_app(f, true);
        let err = text(renew(&app, &s).await);
        assert!(err.contains(want), "{status}: {err}");
        post.assert_async().await;
        let state = app.state::<crate::AppState>();
        let conn = state.db.lock().unwrap();
        let recorded: i64 = conn
            .query_row("SELECT COUNT(*) FROM shakedex_market_expiry", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(recorded, 0, "{status}: nothing is recorded");
    }
}
