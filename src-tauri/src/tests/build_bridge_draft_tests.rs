//! Tests for `build_bridge_draft_inner`, the part of `build_bridge_hns_draft`
//! that needs no Tauri State and no network: the live reads (route, fee box,
//! events, tip) stay in the command and arrive here as a `Quote`. Also the
//! bridge's confirmation rows, its sign-path check, the speed-up refusal and
//! the Send refusal of Rosen's lock addresses.

use std::collections::HashMap;

use crate::commands::draft_ctx::Ctx;
use crate::commands::rosen::{build_bridge_draft_inner, fees_still_hold};
use crate::commands::tx::{
    confirm_details_for_draft, confirm_details_with, ensure_reviewed, refuse_send_to_rosen_lock,
};
use crate::db;
use crate::error::AppError;
use crate::noncustodial::derivation::{self, BRANCH_CHANGE};
use crate::noncustodial::hd::ExtendedPubKey;
use crate::noncustodial::network::Network;
use crate::noncustodial::rosen::{
    self, Target, LOCK_ADDRESS, ROSEN_BRIDGE_ACTION, STAGING_LOCK_ADDRESS,
};
use crate::noncustodial::send::SpendableCoin;
use crate::noncustodial::types::doos_to_hns_string as hns;
use crate::providers::rosen::{quote, FeeConfig, Quote};

const PROFILE: &str = "bridge_profile";
const HNS: u64 = 1_000_000;
/// A lowercase EVM address: no checksum case to get wrong.
const ETH_ADDR: &str = "0x52908400098527886e0f7030069857d2e4169ee7";

/// secp256k1 generator point G in compressed form.
const GENERATOR_PUBKEY: [u8; 33] = [
    0x02, 0x79, 0xBE, 0x66, 0x7E, 0xF9, 0xDC, 0xBB, 0xAC, 0x55, 0xA0, 0x62, 0x95, 0xCE, 0x87, 0x0B,
    0x07, 0x02, 0x9B, 0xFC, 0xDB, 0x2D, 0xCE, 0x28, 0xD9, 0x59, 0xF2, 0x81, 0x5B, 0x16, 0xF8, 0x17,
    0x98,
];

fn xpub() -> ExtendedPubKey {
    ExtendedPubKey::from_parts(&GENERATOR_PUBKEY, &[7u8; 32]).unwrap()
}

/// The fees of 2026-12-04 for Ethereum: 9,531.434672 HNS bridge fee, 7.140145
/// HNS network fee, 0.5 % ratio.
fn eth_quote(amount: u64) -> Quote {
    let cfg = FeeConfig {
        target: Target::Ethereum,
        start_height: 350_000,
        bridge_fee: 9_531_434_672,
        network_fee: 7_140_145,
        ratio_bp: 50,
    };
    quote(&cfg, &cfg, None, amount)
}

/// A mainnet recovery-phrase profile (with its real xpub, so the sign-path
/// check re-derives the same change address) holding one coin of
/// `funding_hns`.
fn setup(funding_hns: u64) -> (rusqlite::Connection, Ctx) {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    db::migrations::run(&conn).unwrap();
    let network = Network::Main;
    let xpub = xpub();
    db::queries::insert_wallet_profile(
        &conn,
        PROFILE,
        "Bridge",
        "mnemonic_hot",
        "mainnet",
        &xpub.to_base58check(network),
        0,
        false,
    )
    .unwrap();
    let change = derivation::derive_one(network, &xpub, BRANCH_CHANGE, 0).unwrap();
    let recv0 = derivation::derive_one(network, &xpub, derivation::BRANCH_RECEIVE, 0).unwrap();
    let txid = "aa".repeat(32);
    let value = funding_hns * HNS;
    conn.execute(
        "INSERT INTO tracked_utxos
            (txid, vout, wallet_profile_id, address, script_pubkey_hex,
             value_doos, covenant_type, covenant_json, spend_class, spent_by_txid)
         VALUES (?1, 0, ?2, ?3, 'deadbeef', ?4, 0, NULL, 'liquid_hns', NULL)",
        rusqlite::params![txid, PROFILE, recv0.address, value as i64],
    )
    .unwrap();
    let ctx = Ctx {
        profile_id: PROFILE.into(),
        profile_kind: "mnemonic_hot".into(),
        network,
        account: 0,
        account_xpub: xpub,
        change_address: change.address,
        funding: vec![SpendableCoin {
            txid,
            vout: 0,
            value,
            branch: derivation::BRANCH_RECEIVE,
            child_index: 0,
        }],
        settings: HashMap::new(),
        node: crate::noncustodial::rpc::NodeRpcClient::new(
            "http://127.0.0.1:1",
            "",
            crate::noncustodial::rpc::ChainSource::LocalNode,
        ),
    };
    (conn, ctx)
}

fn draft_count(conn: &rusqlite::Connection) -> i64 {
    conn.query_row("SELECT COUNT(*) FROM wallet_tx_drafts", [], |r| r.get(0))
        .unwrap()
}

fn plan_of(conn: &rusqlite::Connection, id: &str) -> crate::noncustodial::actions::DraftPlan {
    let row = db::queries::get_tx_draft(conn, id).unwrap().unwrap();
    serde_json::from_str(&row.signing_inputs_json).unwrap()
}

#[test]
fn bridge_outputs_are_chunks_then_lock_then_change() {
    let (conn, ctx) = setup(50_000);
    let q = eth_quote(20_000 * HNS);
    let s = build_bridge_draft_inner(&conn, &ctx, &q, ETH_ADDR, 100).unwrap();
    assert_eq!(s.action, ROSEN_BRIDGE_ACTION);

    let plan = plan_of(&conn, &s.id);
    let addr_bytes = rosen::encode_address(Target::Ethereum, ETH_ADDR).unwrap();
    let payload =
        rosen::payload(Target::Ethereum, q.bridge_fee, q.network_fee, &addr_bytes).unwrap();
    let chunks = rosen::chunk_outputs(Network::Main, &payload).unwrap();
    // 18 header bytes + 20 address bytes: two chunks.
    assert_eq!(chunks.len(), 2);
    for (i, c) in chunks.iter().enumerate() {
        let o = &plan.outputs[i];
        assert_eq!(o.value, 1000 + i as u64);
        assert_eq!(o.address, c.address);
        assert_eq!(o.covenant_type, 0, "a chunk carries no covenant");
    }
    let lock = &plan.outputs[chunks.len()];
    assert_eq!(lock.value, q.amount);
    assert_eq!(lock.address, LOCK_ADDRESS);
    assert_eq!(lock.covenant_type, 0);
    assert_eq!(plan.outputs.len(), chunks.len() + 2, "chunks, lock, change");
    assert_eq!(plan.change_output_index, Some(chunks.len() + 1));
    assert_eq!(plan.outputs[chunks.len() + 1].address, ctx.change_address);

    let pairs: Vec<(u64, String)> = plan
        .outputs
        .iter()
        .map(|o| (o.value, o.address.clone()))
        .collect();
    let d = rosen::decode_outputs(Network::Main, &pairs).unwrap();
    assert_eq!(d.target, Target::Ethereum);
    assert_eq!(d.bridge_fee, q.bridge_fee);
    assert_eq!(d.network_fee, q.network_fee);
    assert_eq!(d.addr_bytes, addr_bytes);
}

/// A quote whose worst fees exceed the config in force: a later config
/// charges a 9,900 HNS flat fee and a 131.20621 HNS network fee.
fn eth_quote_with_a_rise(amount: u64) -> Quote {
    let in_force = FeeConfig {
        target: Target::Ethereum,
        start_height: 350_000,
        bridge_fee: 9_531_434_672,
        network_fee: 7_140_145,
        ratio_bp: 50,
    };
    let worst = FeeConfig {
        bridge_fee: 9_900_000_000,
        network_fee: 131_206_210,
        ..in_force.clone()
    };
    quote(&in_force, &worst, None, amount)
}

#[test]
fn payload_record_and_rows_carry_the_declared_fees_not_the_worst() {
    let (conn, ctx) = setup(50_000);
    let q = eth_quote_with_a_rise(20_000 * HNS);
    assert!(q.worst_bridge_fee > q.bridge_fee && q.worst_network_fee > q.network_fee);
    let s = build_bridge_draft_inner(&conn, &ctx, &q, ETH_ADDR, 100).unwrap();

    let plan = plan_of(&conn, &s.id);
    let pairs: Vec<(u64, String)> = plan
        .outputs
        .iter()
        .map(|o| (o.value, o.address.clone()))
        .collect();
    let d = rosen::decode_outputs(Network::Main, &pairs).unwrap();
    assert_eq!(d.bridge_fee, 9_531_434_672);
    assert_eq!(d.network_fee, 7_140_145);
    let rec = db::queries::get_rosen_bridge(&conn, &s.id)
        .unwrap()
        .unwrap();
    assert_eq!(rec.bridge_fee_doos, 9_531_434_672);
    assert_eq!(rec.network_fee_doos, 7_140_145);
    let draft = db::queries::get_tx_draft(&conn, &s.id).unwrap().unwrap();
    let rows = rows_of(&confirm_details_with(&draft, &|_| None, &|_| Some(rec.clone())).unwrap());
    assert_eq!(value(&rows, "Bridge fee"), hns(9_531_434_672u64));
    assert_eq!(
        value(&rows, "You receive ≈"),
        format!("{} on Ethereum", hns(q.receive))
    );
}

#[test]
fn amount_below_the_minimum_is_refused() {
    let (conn, ctx) = setup(50_000);
    let q = eth_quote(9_000 * HNS);
    assert!(q.amount < q.minimum);
    let err = build_bridge_draft_inner(&conn, &ctx, &q, ETH_ADDR, 100).unwrap_err();
    let msg = err.to_string();
    let minimum = hns(q.minimum);
    assert!(msg.contains(&minimum), "names the minimum {minimum}: {msg}");
    assert_eq!(draft_count(&conn), 0);
}

#[test]
fn only_a_recovery_phrase_wallet_can_bridge() {
    let (conn, mut ctx) = setup(50_000);
    ctx.profile_kind = "ledger_hardware".into();
    let err =
        build_bridge_draft_inner(&conn, &ctx, &eth_quote(20_000 * HNS), ETH_ADDR, 100).unwrap_err();
    match err {
        AppError::InvalidInput(m) => assert_eq!(
            m,
            "Bridging works only from a recovery-phrase wallet for now."
        ),
        other => panic!("{other:?}"),
    }
    assert_eq!(draft_count(&conn), 0);
}

#[test]
fn only_mainnet_can_bridge() {
    let (conn, mut ctx) = setup(50_000);
    ctx.network = Network::Regtest;
    let err =
        build_bridge_draft_inner(&conn, &ctx, &eth_quote(20_000 * HNS), ETH_ADDR, 100).unwrap_err();
    // The gate's own refusal: without it the build still fails, on the
    // mainnet addresses under a regtest network.
    match err {
        AppError::InvalidInput(m) => assert_eq!(
            m,
            "Rosen bridges only mainnet HNS: switch to a mainnet wallet."
        ),
        other => panic!("{other:?}"),
    }
    assert_eq!(draft_count(&conn), 0);
}

#[test]
fn a_bad_destination_is_refused_before_anything_is_stored() {
    let (conn, ctx) = setup(50_000);
    let err =
        build_bridge_draft_inner(&conn, &ctx, &eth_quote(20_000 * HNS), "0x1234", 100).unwrap_err();
    assert!(matches!(err, AppError::InvalidInput(_)), "{err:?}");
    assert_eq!(draft_count(&conn), 0);
}

#[test]
fn the_bridge_is_recorded_with_its_txid() {
    let (conn, ctx) = setup(50_000);
    let q = eth_quote(20_000 * HNS);
    let s = build_bridge_draft_inner(&conn, &ctx, &q, ETH_ADDR, 100).unwrap();
    let rec = db::queries::get_rosen_bridge(&conn, &s.id)
        .unwrap()
        .unwrap();
    assert_eq!(rec.wallet_profile_id, PROFILE);
    assert_eq!(rec.target, "ethereum");
    assert_eq!(rec.to_address, ETH_ADDR);
    assert_eq!(rec.amount_doos, q.amount as i64);
    assert_eq!(rec.bridge_fee_doos, q.bridge_fee as i64);
    assert_eq!(rec.network_fee_doos, q.network_fee as i64);
    assert_eq!(Some(rec.txid.as_str()), s.summary["txid"].as_str());
    // The funding coin is reserved by the same draft.
    let reserved: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM tracked_utxos WHERE reserved_by_draft_id = ?1",
            [&s.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(reserved, 1);
    // An unsent draft deleted takes its record with it.
    db::queries::delete_tx_draft(&conn, &s.id).unwrap();
    assert!(db::queries::get_rosen_bridge(&conn, &s.id)
        .unwrap()
        .is_none());
}

fn rows_of(details: &serde_json::Value) -> Vec<(String, String)> {
    details["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["label"].as_str().unwrap().to_string(),
                r["value"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

fn value<'a>(rows: &'a [(String, String)], label: &str) -> &'a str {
    &rows
        .iter()
        .find(|(l, _)| l == label)
        .unwrap_or_else(|| panic!("no '{label}' row in {rows:?}"))
        .1
}

#[test]
fn confirm_rows_name_the_chain_address_fees_and_receive() {
    let (conn, ctx) = setup(50_000);
    let q = eth_quote(20_000 * HNS);
    let s = build_bridge_draft_inner(&conn, &ctx, &q, ETH_ADDR, 100).unwrap();
    let draft = db::queries::get_tx_draft(&conn, &s.id).unwrap().unwrap();
    let details = confirm_details_with(&draft, &|_| None, &|id| {
        db::queries::get_rosen_bridge(&conn, id).unwrap()
    })
    .unwrap();
    let rows = rows_of(&details);
    assert_eq!(value(&rows, "Action"), "Bridge HNS");
    assert_eq!(value(&rows, "To chain"), "Ethereum");
    assert_eq!(value(&rows, "To address"), ETH_ADDR);
    assert_eq!(value(&rows, "Amount locked"), hns(q.amount));
    assert_eq!(value(&rows, "Bridge fee"), hns(q.bridge_fee));
    assert_eq!(value(&rows, "Network fee on Ethereum"), hns(q.network_fee));
    assert_eq!(
        value(&rows, "You receive ≈"),
        format!("{} on Ethereum", hns(q.receive))
    );
    assert_eq!(
        value(&rows, "Rosen data"),
        "2 × 0.001 HNS (0.002001 HNS, not spendable)"
    );
    assert_eq!(
        value(&rows, "Handshake transaction fee"),
        hns(s.summary["feeDoos"].as_i64().unwrap())
    );
    assert!(!rows.iter().any(|(l, _)| l == "Fee" || l == "Network fee"));
    assert_eq!(value(&rows, "Txid"), s.summary["txid"].as_str().unwrap());
    assert!(rows.iter().any(|(l, v)| l == "Warning"
        && v == "The bridge may charge more if Rosen changes its fee before it processes \
                 this. Rosen has no refund."));
}

#[test]
fn a_bridge_is_not_confirmed_without_a_record_matching_its_plan() {
    let (conn, ctx) = setup(50_000);
    let s = build_bridge_draft_inner(&conn, &ctx, &eth_quote(20_000 * HNS), ETH_ADDR, 100).unwrap();
    let draft = db::queries::get_tx_draft(&conn, &s.id).unwrap().unwrap();
    // No record at hand.
    assert!(confirm_details_for_draft(&draft).is_err());
    // A record naming another address than the plan's payload.
    let mut rec = db::queries::get_rosen_bridge(&conn, &s.id)
        .unwrap()
        .unwrap();
    rec.to_address = "0x0000000000000000000000000000000000000001".into();
    assert!(confirm_details_with(&draft, &|_| None, &|_| Some(rec.clone())).is_err());
    // A record with another amount than the lock output.
    let mut rec = db::queries::get_rosen_bridge(&conn, &s.id)
        .unwrap()
        .unwrap();
    rec.amount_doos += 1;
    assert!(confirm_details_with(&draft, &|_| None, &|_| Some(rec.clone())).is_err());

    let rec = db::queries::get_rosen_bridge(&conn, &s.id)
        .unwrap()
        .unwrap();
    let with_plan = |edit: &dyn Fn(&mut crate::noncustodial::actions::DraftPlan)| {
        let mut plan = plan_of(&conn, &s.id);
        edit(&mut plan);
        let mut d = draft.clone();
        d.signing_inputs_json = serde_json::to_string(&plan).unwrap();
        confirm_details_with(&d, &|_| None, &|_| Some(rec.clone()))
    };
    with_plan(&|_| {}).unwrap();
    // Change anywhere but last: the outputs other than change still read as
    // chunks then lock, but Rosen would read the change as a chunk.
    let err = with_plan(&|p| {
        let change = p.outputs.pop().unwrap();
        p.outputs.insert(0, change);
        p.change_output_index = Some(0);
    })
    .unwrap_err();
    assert!(err.to_string().contains("does not match"), "{err}");
    // A chunk carrying covenant items, though its type is NONE.
    let err = with_plan(&|p| p.outputs[0].covenant_items_hex = vec!["00".into()]).unwrap_err();
    assert!(err.to_string().contains("does not match"), "{err}");
    // So does the lock.
    let err = with_plan(&|p| {
        let lock = p.outputs.len() - 2;
        p.outputs[lock].covenant_items_hex = vec!["00".into()];
    })
    .unwrap_err();
    assert!(err.to_string().contains("does not match"), "{err}");
}

#[test]
fn the_bridge_draft_signs_on_the_generic_plan_path() {
    let (conn, ctx) = setup(50_000);
    let s = build_bridge_draft_inner(&conn, &ctx, &eth_quote(20_000 * HNS), ETH_ADDR, 100).unwrap();
    let draft = db::queries::get_tx_draft(&conn, &s.id).unwrap().unwrap();
    let profile = db::queries::get_wallet_profile(&conn, PROFILE)
        .unwrap()
        .unwrap();
    ensure_reviewed(&draft, &profile, &[]).unwrap();
}

#[test]
fn send_refuses_both_rosen_lock_addresses() {
    let msg = "This is Rosen Bridge's address. A plain send there cannot be bridged and would \
               likely be lost. Use Bridge HNS on the Exchange page.";
    for addr in [
        LOCK_ADDRESS.to_string(),
        STAGING_LOCK_ADDRESS.to_string(),
        LOCK_ADDRESS.to_ascii_uppercase(),
    ] {
        match refuse_send_to_rosen_lock(&addr) {
            Err(AppError::InvalidInput(m)) => assert_eq!(m, msg),
            other => panic!("{addr} not refused: {other:?}"),
        }
    }
    let (_, ctx) = setup(1);
    refuse_send_to_rosen_lock(&ctx.change_address).unwrap();
}

#[test]
fn speed_up_refuses_a_bridge_draft() {
    let (conn, ctx) = setup(50_000);
    let s = build_bridge_draft_inner(&conn, &ctx, &eth_quote(20_000 * HNS), ETH_ADDR, 100).unwrap();
    let draft = db::queries::get_tx_draft(&conn, &s.id).unwrap().unwrap();
    let err = crate::noncustodial::speed_up::parent_change_index(
        &draft.action,
        &draft.signing_inputs_json,
        &draft.summary_json,
    )
    .unwrap_err();
    assert!(matches!(err, AppError::InvalidInput(_)), "{err:?}");
    assert!(err.to_string().contains("bridge"), "{err}");
}

#[test]
fn a_bridge_is_refused_at_sign_or_send_once_rosens_fee_moved() {
    let changed = "Rosen's fee changed since this bridge was built. Build the bridge again.";
    let (conn, ctx) = setup(50_000);
    let built = eth_quote(20_000 * HNS);
    let s = build_bridge_draft_inner(&conn, &ctx, &built, ETH_ADDR, 100).unwrap();
    let rec = db::queries::get_rosen_bridge(&conn, &s.id)
        .unwrap()
        .unwrap();
    // Unchanged fees: the bridge still goes out.
    fees_still_hold(&rec, &eth_quote(20_000 * HNS)).unwrap();

    let refused = |fresh: &Quote| match fees_still_hold(&rec, fresh) {
        Err(AppError::InvalidInput(m)) => assert_eq!(m, changed, "{fresh:?}"),
        other => panic!("not refused for {fresh:?}: {other:?}"),
    };
    // The declared bridge fee rose, or fell: the payload in the signed
    // transaction no longer says what Rosen declares now.
    let mut fresh = built.clone();
    fresh.bridge_fee += 1;
    refused(&fresh);
    fresh.bridge_fee -= 2;
    refused(&fresh);
    // The declared network fee changed.
    let mut fresh = built.clone();
    fresh.network_fee += 1;
    refused(&fresh);
    // The declared fees held, but the worst fees rose past the amount.
    let mut fresh = built.clone();
    fresh.minimum = fresh.amount + 1;
    refused(&fresh);
    // A quote for another amount or chain is not this bridge's.
    let mut fresh = built.clone();
    fresh.amount += 1;
    refused(&fresh);
    let mut fresh = built;
    fresh.target = Target::Cardano;
    refused(&fresh);
}
