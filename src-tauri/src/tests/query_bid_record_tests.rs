//! The bid record the secure window reads back before it signs a BID
//! (`get_bid_by_blind`), and the wallet profile rename: the answers for a
//! row that is missing or cannot be read.

use crate::db::queries;
use crate::error::AppError;

fn conn_with_profile() -> rusqlite::Connection {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    crate::db::migrations::run(&conn).unwrap();
    queries::insert_wallet_profile(
        &conn,
        "p1",
        "Primary",
        "mnemonic_hot",
        "regtest",
        "xpubFAKE",
        0,
        false,
    )
    .unwrap();
    conn
}

fn commit(conn: &rusqlite::Connection, value: i64, nonce_hex: &str, blind_hex: &str) {
    queries::insert_bid_commitment(
        conn, "p1", "myname", "aabb", "rs1qbid", 1, 0, value, value, nonce_hex, blind_hex,
    )
    .unwrap();
}

#[test]
fn a_bid_record_is_read_back_by_its_blind_in_any_case() {
    let conn = conn_with_profile();
    let nonce = "11".repeat(32);
    commit(&conn, 100_000, &nonce, "ABCD01");
    let rec = queries::get_bid_by_blind(&conn, "p1", "abcd01")
        .unwrap()
        .expect("the record");
    assert_eq!(rec.value, 100_000);
    assert_eq!(rec.nonce, [0x11; 32]);
}

#[test]
fn a_bid_record_that_is_missing_or_unreadable_is_no_record() {
    let conn = conn_with_profile();
    let nonce = "11".repeat(32);
    commit(&conn, -1, &nonce, "b1");
    commit(&conn, 5, "not hex", "b2");
    commit(&conn, 5, &"22".repeat(31), "b3");

    // No row at all, or a row of another profile.
    assert!(queries::get_bid_by_blind(&conn, "p1", "ff")
        .unwrap()
        .is_none());
    assert!(queries::get_bid_by_blind(&conn, "p2", "b1")
        .unwrap()
        .is_none());
    // A negative value, a nonce that is not hex, a nonce of 31 bytes.
    for blind in ["b1", "b2", "b3"] {
        assert!(
            queries::get_bid_by_blind(&conn, "p1", blind)
                .unwrap()
                .is_none(),
            "{blind}"
        );
    }
}

#[test]
fn renaming_a_profile_that_does_not_exist_is_not_found() {
    let conn = conn_with_profile();
    let e = queries::rename_wallet_profile(&conn, "nope", "Name").unwrap_err();
    assert!(
        matches!(e, AppError::NotFound(ref m) if m == "wallet profile nope"),
        "{e:?}"
    );
    queries::rename_wallet_profile(&conn, "p1", "Renamed").unwrap();
}
