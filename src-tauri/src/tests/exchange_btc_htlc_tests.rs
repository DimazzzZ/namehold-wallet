//! The BTC lock's spends run through Bitcoin Core's own script interpreter
//! (libbitcoinconsensus, via rust-bitcoin's `bitcoinconsensus` feature,
//! enabled for tests only). Spec R1, R5, R6.

use bitcoin::consensus::validation::verify_transaction;
use bitcoin::hashes::Hash;
use bitcoin::{Amount, OutPoint, ScriptBuf, Transaction, TxOut, Txid, Witness};
use secp256k1::{PublicKey, Secp256k1, SecretKey};
use sha2::{Digest, Sha256};

use crate::noncustodial::exchange::btc_htlc;
use crate::noncustodial::exchange::script::{self, HtlcParams};
use crate::noncustodial::network::Network;

fn key(label: &str) -> SecretKey {
    SecretKey::from_byte_array(Sha256::digest(label.as_bytes()).into()).unwrap()
}

fn pubkey(k: &SecretKey) -> [u8; 33] {
    PublicKey::from_secret_key(&Secp256k1::new(), k).serialize()
}

fn secret() -> [u8; 32] {
    Sha256::digest(b"btc secret").into()
}

const REFUND_AT: u64 = 1_800_000_000;
const VALUE: u64 = 1_000_000;

fn params_for(secret: &[u8]) -> HtlcParams {
    HtlcParams {
        hash: Sha256::digest(secret).into(),
        claim_pubkey: pubkey(&key("seller btc claim")),
        refund_pubkey: pubkey(&key("buyer btc refund")),
        refund_lock_time: btc_htlc::encode_time_lock(REFUND_AT).unwrap(),
    }
}

fn params() -> HtlcParams {
    params_for(&secret())
}

fn lock_at() -> OutPoint {
    OutPoint {
        txid: Txid::from_byte_array([0x21; 32]),
        vout: 1,
    }
}

fn payout(label: &str) -> bitcoin::Address {
    crate::noncustodial::exchange::btc_account::p2wpkh(Network::Regtest, &pubkey(&key(label)))
        .unwrap()
}

/// Bitcoin Core's verdict on `tx` spending a lock of `p` worth `value`.
fn core_verifies(tx: &Transaction, p: &HtlcParams, value: u64) -> Result<(), String> {
    let spent = TxOut {
        value: Amount::from_sat(value),
        script_pubkey: btc_htlc::lock_script_pubkey(p),
    };
    verify_transaction(tx, |o| {
        (*o == tx.input[0].previous_output).then(|| spent.clone())
    })
    .map_err(|e| format!("{e:?}"))
}

fn claim(p: &HtlcParams, fee: u64) -> btc_htlc::PresignedSpend {
    btc_htlc::sign_claim(
        p,
        lock_at(),
        VALUE,
        &key("seller btc claim"),
        &payout("seller"),
        fee,
        1,
    )
    .unwrap()
}

fn refund(p: &HtlcParams, fee: u64) -> btc_htlc::PresignedSpend {
    btc_htlc::sign_refund(
        p,
        lock_at(),
        VALUE,
        &key("buyer btc refund"),
        &payout("buyer"),
        fee,
        1,
    )
    .unwrap()
}

#[test]
fn the_claim_with_the_secret_passes_consensus() {
    let p = params();
    let tx = btc_htlc::finish_claim(&claim(&p, 1000), &p, &secret()).unwrap();
    core_verifies(&tx, &p, VALUE).unwrap();
}

#[test]
fn the_refund_passes_consensus() {
    let p = params();
    let tx = btc_htlc::refund_tx(&refund(&p, 1000), &p).unwrap();
    assert_eq!(u64::from(tx.lock_time.to_consensus_u32()), REFUND_AT);
    core_verifies(&tx, &p, VALUE).unwrap();
}

#[test]
fn the_presigned_claim_without_the_secret_fails_consensus() {
    let p = params();
    let tx = btc_htlc::decode(&claim(&p, 1000).tx_hex).unwrap();
    assert!(core_verifies(&tx, &p, VALUE).is_err());
}

#[test]
fn a_wrong_secret_fails_consensus_and_is_refused_by_finish() {
    let p = params();
    assert!(btc_htlc::finish_claim(&claim(&p, 1000), &p, &[3u8; 32]).is_err());
    let mut tx = btc_htlc::finish_claim(&claim(&p, 1000), &p, &secret()).unwrap();
    let mut items = tx.input[0].witness.to_vec();
    items[1] = vec![3u8; 32];
    tx.input[0].witness = Witness::from_slice(&items);
    assert!(core_verifies(&tx, &p, VALUE).is_err());
}

#[test]
fn a_secret_of_33_bytes_fails_consensus_even_when_its_hash_matches() {
    let long = [0x44u8; 33];
    let p = params_for(&long);
    let mut tx = btc_htlc::decode(&claim(&p, 1000).tx_hex).unwrap();
    let mut items = tx.input[0].witness.to_vec();
    items[1] = long.to_vec();
    tx.input[0].witness = Witness::from_slice(&items);
    let err = core_verifies(&tx, &p, VALUE).unwrap_err();
    eprintln!("33-byte secret: {err}");
}

#[test]
fn a_claim_of_another_value_fails_consensus() {
    let p = params();
    let tx = btc_htlc::finish_claim(&claim(&p, 1000), &p, &secret()).unwrap();
    assert!(core_verifies(&tx, &p, VALUE + 1).is_err());
}

#[test]
fn an_early_refund_or_one_with_a_final_sequence_fails_consensus() {
    let p = params();
    // Lock time one second short of the script's.
    let mut tx = btc_htlc::refund_tx(&refund(&p, 1000), &p).unwrap();
    tx.lock_time = bitcoin::absolute::LockTime::from_consensus(p.refund_lock_time - 1);
    assert!(core_verifies(&tx, &p, VALUE).is_err());
    // Final sequence disables the lock time, which CLTV refuses.
    let mut tx = btc_htlc::refund_tx(&refund(&p, 1000), &p).unwrap();
    tx.input[0].sequence = bitcoin::Sequence::MAX;
    assert!(core_verifies(&tx, &p, VALUE).is_err());
}

#[test]
fn the_wrong_key_cannot_sign_either_path() {
    let p = params();
    assert!(btc_htlc::sign_claim(
        &p,
        lock_at(),
        VALUE,
        &key("buyer btc refund"),
        &payout("x"),
        1000,
        1
    )
    .is_err());
    assert!(btc_htlc::sign_refund(
        &p,
        lock_at(),
        VALUE,
        &key("seller btc claim"),
        &payout("x"),
        1000,
        1
    )
    .is_err());
}

#[test]
fn the_destination_and_amount_are_signed() {
    let p = params();
    let mut tx = btc_htlc::finish_claim(&claim(&p, 1000), &p, &secret()).unwrap();
    tx.output[0].script_pubkey = payout("thief").script_pubkey();
    assert!(core_verifies(&tx, &p, VALUE).is_err());
    let mut tx = btc_htlc::finish_claim(&claim(&p, 1000), &p, &secret()).unwrap();
    tx.output[0].value = Amount::from_sat(VALUE - 10);
    assert!(core_verifies(&tx, &p, VALUE).is_err());
}

#[test]
fn every_spend_signals_replacement() {
    let p = params();
    for tx in [
        btc_htlc::finish_claim(&claim(&p, 1000), &p, &secret()).unwrap(),
        btc_htlc::refund_tx(&refund(&p, 1000), &p).unwrap(),
    ] {
        assert!(tx.is_explicitly_rbf());
    }
}

#[test]
fn the_estimated_vsize_is_never_below_the_signed_one() {
    let p = params();
    for claim_path in [true, false] {
        let est = btc_htlc::spend_vsize(&p, &payout("seller"), claim_path);
        let tx = if claim_path {
            btc_htlc::finish_claim(&claim(&p, est), &p, &secret()).unwrap()
        } else {
            btc_htlc::refund_tx(&refund(&p, est), &p).unwrap()
        };
        let real = tx.vsize() as u64;
        assert!(
            est >= real && est - real <= 1,
            "estimate {est}, real {real}"
        );
    }
}

#[test]
fn a_spend_that_leaves_dust_is_refused() {
    let p = params();
    assert!(btc_htlc::sign_claim(
        &p,
        lock_at(),
        VALUE,
        &key("seller btc claim"),
        &payout("s"),
        VALUE - 100,
        1
    )
    .is_err());
    assert!(btc_htlc::sign_claim(
        &p,
        lock_at(),
        VALUE,
        &key("seller btc claim"),
        &payout("s"),
        VALUE + 1,
        1
    )
    .is_err());
}

#[test]
fn bitcoin_time_locks_are_times_and_open_strictly_after_the_median_time() {
    assert!(btc_htlc::encode_time_lock(499_999_999).is_err());
    assert!(btc_htlc::encode_time_lock(u64::from(u32::MAX) + 1).is_err());
    let lock = btc_htlc::encode_time_lock(REFUND_AT).unwrap();
    assert!(!btc_htlc::time_lock_open(lock, REFUND_AT));
    assert!(btc_htlc::time_lock_open(lock, REFUND_AT + 1));
    assert!(
        !btc_htlc::time_lock_open(400_000, u64::MAX),
        "a height is not a time"
    );
}

#[test]
fn the_lock_is_recognised_only_by_its_exact_output() {
    let p = params();
    let out = TxOut {
        value: Amount::from_sat(VALUE),
        script_pubkey: btc_htlc::lock_script_pubkey(&p),
    };
    assert!(btc_htlc::is_lock_output(&out, &p, VALUE));
    assert!(!btc_htlc::is_lock_output(&out, &p, VALUE - 1));
    let mut other = p.clone();
    other.refund_lock_time += 1;
    assert!(!btc_htlc::is_lock_output(&out, &other, VALUE));
    let p2pkh_like = TxOut {
        value: Amount::from_sat(VALUE),
        script_pubkey: ScriptBuf::from_bytes(p.script()),
    };
    assert!(!btc_htlc::is_lock_output(&p2pkh_like, &p, VALUE));
}

#[test]
fn a_witness_secret_is_read_only_from_a_claim_of_this_lock() {
    let p = params();
    let tx = btc_htlc::finish_claim(&claim(&p, 1000), &p, &secret()).unwrap();
    let items = tx.input[0].witness.to_vec();
    assert_eq!(
        script::secret_from_claim_witness(&p, &items),
        Some(secret())
    );
    let tx = btc_htlc::refund_tx(&refund(&p, 1000), &p).unwrap();
    assert_eq!(
        script::secret_from_claim_witness(&p, &tx.input[0].witness.to_vec()),
        None
    );
}

#[test]
fn addresses_are_of_the_paired_bitcoin_network() {
    let p = params();
    assert!(btc_htlc::lock_address(Network::Main, &p)
        .to_string()
        .starts_with("bc1q"));
    assert!(btc_htlc::lock_address(Network::Regtest, &p)
        .to_string()
        .starts_with("bcrt1q"));
    assert!(btc_htlc::parse_address(Network::Main, &payout("x").to_string()).is_err());
    assert!(btc_htlc::parse_address(Network::Regtest, &payout("x").to_string()).is_ok());
}

#[test]
fn a_refund_of_a_lock_with_a_height_is_refused_at_the_threshold() {
    // BIP 113: a lock time below 500 000 000 is a height, which a BTC lock's
    // refund never is.
    let mut p = params();
    let sign = |p: &HtlcParams| {
        btc_htlc::sign_refund(
            p,
            lock_at(),
            VALUE,
            &key("buyer btc refund"),
            &payout("buyer"),
            1000,
            1,
        )
    };
    for height in [1, btc_htlc::LOCKTIME_THRESHOLD - 1] {
        p.refund_lock_time = height;
        let e = sign(&p).unwrap_err().to_string();
        assert!(e.contains("not a height"), "{height}: {e}");
    }
    p.refund_lock_time = btc_htlc::LOCKTIME_THRESHOLD;
    sign(&p).unwrap();
}

#[test]
fn finishing_a_presigned_spend_that_is_not_a_claim_of_this_lock_is_refused() {
    let p = params();
    // A refund has three witness items, not four.
    let e = btc_htlc::finish_claim(&refund(&p, 1000), &p, &secret()).unwrap_err();
    assert!(e.to_string().contains("not a claim of this lock"), "{e}");
    // A claim of another lock with the same hash.
    let mut other = p.clone();
    other.refund_lock_time += 1;
    let e = btc_htlc::finish_claim(&claim(&other, 1000), &p, &secret()).unwrap_err();
    assert!(e.to_string().contains("not a claim of this lock"), "{e}");
    // Not a transaction at all.
    let junk = btc_htlc::PresignedSpend {
        tx_hex: "zz".into(),
        fee: 0,
        fee_rate: 0,
    };
    assert!(btc_htlc::finish_claim(&junk, &p, &secret()).is_err());
    assert!(btc_htlc::refund_tx(&junk, &p).is_err());
    // The claim is no refund.
    assert!(btc_htlc::refund_tx(&claim(&p, 1000), &p).is_err());
}

#[test]
fn a_txid_is_shown_byte_reversed_and_parses_back() {
    let p = params();
    let tx = btc_htlc::refund_tx(&refund(&p, 1000), &p).unwrap();
    let shown = btc_htlc::txid_hex(&tx);
    let mut natural = tx.compute_txid().to_byte_array();
    natural.reverse();
    assert_eq!(shown, hex::encode(natural));
    assert_eq!(btc_htlc::parse_txid(&shown).unwrap(), tx.compute_txid());
    assert!(btc_htlc::parse_txid("not a txid").is_err());
}

#[test]
fn malformed_addresses_transactions_and_lock_parameters_are_refused() {
    let e = btc_htlc::parse_address(Network::Regtest, "not an address").unwrap_err();
    assert!(e.to_string().contains("is not a Bitcoin address"), "{e}");
    // Hex, but not a transaction.
    let e = btc_htlc::decode("00").unwrap_err();
    assert!(e.to_string().contains("not a Bitcoin transaction"), "{e}");
    // One key on both paths: neither spend is signed.
    let mut same = params();
    same.refund_pubkey = same.claim_pubkey;
    let claim = btc_htlc::sign_claim(
        &same,
        lock_at(),
        VALUE,
        &key("seller btc claim"),
        &payout("s"),
        1000,
        1,
    );
    let refund = btc_htlc::sign_refund(
        &same,
        lock_at(),
        VALUE,
        &key("seller btc claim"),
        &payout("b"),
        1000,
        1,
    );
    for r in [claim, refund] {
        assert!(r.unwrap_err().to_string().contains("must differ"));
    }
    // A refund whose fee is more than the lock.
    let e = btc_htlc::sign_refund(
        &params(),
        lock_at(),
        VALUE,
        &key("buyer btc refund"),
        &payout("b"),
        VALUE + 1,
        1,
    )
    .unwrap_err();
    assert!(e.to_string().contains("more than the lock"), "{e}");
}

/// The same signature with `s` replaced by `n - s` (its high-S twin), which
/// verifies mathematically but which Bitcoin's standardness refuses.
fn high_s(sig_with_type: &[u8]) -> Vec<u8> {
    const N: [u8; 32] = [
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xfe, 0xba, 0xae, 0xdc, 0xe6, 0xaf, 0x48, 0xa0, 0x3b, 0xbf, 0xd2, 0x5e, 0x8c, 0xd0, 0x36,
        0x41, 0x41,
    ];
    let (ty, der) = sig_with_type.split_last().unwrap();
    let sig = bitcoin::secp256k1::ecdsa::Signature::from_der(der).unwrap();
    let mut compact = sig.serialize_compact();
    let mut borrow = 0i16;
    for i in (0..32).rev() {
        let d = i16::from(N[i]) - i16::from(compact[32 + i]) - borrow;
        borrow = i16::from(d < 0);
        compact[32 + i] = d.rem_euclid(256) as u8;
    }
    let high = bitcoin::secp256k1::ecdsa::Signature::from_compact(&compact).unwrap();
    let mut out = high.serialize_der().to_vec();
    out.push(*ty);
    out
}

#[test]
fn a_spend_is_signed_only_by_a_low_s_sighash_all_signature_of_the_key() {
    let p = params();
    let tx = btc_htlc::refund_tx(&refund(&p, 1000), &p).unwrap();
    let refund_key = pubkey(&key("buyer btc refund"));
    assert!(btc_htlc::spend_signed_by(&tx, &p, VALUE, &refund_key));
    assert!(!btc_htlc::spend_signed_by(&tx, &p, VALUE + 1, &refund_key));
    assert!(!btc_htlc::spend_signed_by(
        &tx,
        &p,
        VALUE,
        &pubkey(&key("seller btc claim"))
    ));

    let with_sig = |sig: Vec<u8>| {
        let mut t = tx.clone();
        let mut items = t.input[0].witness.to_vec();
        items[0] = sig;
        t.input[0].witness = Witness::from_slice(&items);
        t
    };
    let sig = tx.input[0].witness.to_vec()[0].clone();
    let mut single = sig.clone();
    *single.last_mut().unwrap() = 0x03; // SIGHASH_SINGLE
    let mut no_witness = tx.clone();
    no_witness.input[0].witness = Witness::new();
    let mut no_input = tx.clone();
    no_input.input.clear();
    let refused = [
        ("no input", no_input),
        ("no witness", no_witness),
        ("an empty signature", with_sig(Vec::new())),
        ("another sighash type", with_sig(single)),
        ("not DER", with_sig(vec![0x30, 0x01, 0x01, 0x01])),
        ("high S", with_sig(high_s(&sig))),
    ];
    for (what, t) in refused {
        assert!(
            !btc_htlc::spend_signed_by(&t, &p, VALUE, &refund_key),
            "{what}"
        );
    }
    assert!(
        !btc_htlc::spend_signed_by(&tx, &p, VALUE, &[0u8; 33]),
        "not a public key"
    );
}
