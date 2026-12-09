//! The exchange in light mode (spec 2026-12-08): when it is offered, the
//! watched lock, what counts as seen and how a light-mode node sends. The
//! light wallet is `mock_node_rpc::LightWalletMock`; what hsd answers for it is
//! pinned by `spv_wallet_tests` and, against real nodes, by `live_light_it`.

use std::collections::HashMap;

use super::mock_node_rpc::{LightWalletMock, MockNodeRpc};
use crate::exchange_io::env::{
    node_refusal, NEEDS_LIGHT_FIRST_SYNC, NEEDS_LIGHT_NODE_SYNCED, NEEDS_LIGHT_SETTING,
    NEEDS_LIGHT_WALLET_BEHIND, NEEDS_LOCAL_NODE, NEEDS_RECOVERY_PHRASE,
};
use crate::exchange_io::light;
use crate::noncustodial::network::Network;
use crate::noncustodial::rpc::{BlockchainInfo, ChainSource};

const PROFILE: &str = "7e61b1d2c3a4f5968778695a4b3c2d1e";

fn settings(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn switched_on() -> HashMap<String, String> {
    settings(&[
        ("exchange_light_mode", "true"),
        (&format!("light_wallet_rescanned.{PROFILE}"), "1"),
    ])
}

/// An SPV node's `getblockchaininfo` at `height`, synced or not.
fn info(height: i64, progress: f64) -> BlockchainInfo {
    BlockchainInfo {
        blocks: height,
        headers: Some(height),
        verification_progress: Some(progress),
        chain: Some("regtest".into()),
        bestblockhash: None,
        mediantime: Some(1),
    }
}

fn light_node(wallet_height: Option<i64>, node: BlockchainInfo) -> MockNodeRpc {
    let w = LightWalletMock::watching(&[]);
    *w.height.lock().unwrap() = wallet_height;
    MockNodeRpc::new()
        .with_light_wallet(w)
        .with_blockchain_info(node)
}

#[test]
fn light_mode_without_the_setting_is_refused_and_nothing_is_read() {
    let node = light_node(Some(100), info(100, 1.0));
    assert_eq!(
        node_refusal("mnemonic_hot", &node, &HashMap::new()),
        Some(NEEDS_LIGHT_SETTING)
    );
    assert_eq!(
        node_refusal(
            "mnemonic_hot",
            &node,
            &settings(&[("exchange_light_mode", "false")])
        ),
        Some(NEEDS_LIGHT_SETTING)
    );
    // It names the switch where it is (src/lib/exchangeText.ts LIGHT_MODE_SWITCH).
    assert!(NEEDS_LIGHT_SETTING.contains("\"Exchange in light mode (experimental)\""));
    assert!(NEEDS_LIGHT_SETTING.contains("Settings › Advanced"));
    assert!(node.calls().is_empty(), "{:?}", node.calls());
    // On, light mode passes the node rule (readiness is asked apart).
    assert_eq!(node_refusal("mnemonic_hot", &node, &switched_on()), None);
    // A wallet without its recovery phrase is refused as before.
    assert_eq!(
        node_refusal("watch_only", &node, &switched_on()),
        Some(NEEDS_RECOVERY_PHRASE)
    );
}

#[test]
fn an_spv_node_elsewhere_is_still_a_remote_node() {
    // Another machine's SPV node has no light wallet of this app's.
    let mut far = MockNodeRpc::new().with_source(ChainSource::SpvNode);
    far.node_url = "http://10.0.0.5:12037".into();
    for s in [HashMap::new(), switched_on()] {
        assert_eq!(
            node_refusal("mnemonic_hot", &far, &s),
            Some(NEEDS_LOCAL_NODE)
        );
    }
}

#[tokio::test]
async fn a_light_wallet_that_has_not_finished_its_first_reread_is_refused() {
    let ready = |node: MockNodeRpc, s: HashMap<String, String>| async move {
        light::ready(&node, &s, PROFILE, Network::Regtest, 1_000).await
    };
    // Never reread: the first Sync has not asked hsd for it.
    let s = settings(&[("exchange_light_mode", "true")]);
    assert_eq!(
        ready(light_node(Some(100), info(100, 1.0)), s).await,
        Some(NEEDS_LIGHT_FIRST_SYNC)
    );
    // Asked, and the wallets have not read up to the node's tip yet.
    assert_eq!(
        ready(light_node(Some(40), info(100, 1.0)), switched_on()).await,
        Some(NEEDS_LIGHT_WALLET_BEHIND)
    );
    // A wallet that does not say its height is not known to be done.
    assert_eq!(
        ready(light_node(None, info(100, 1.0)), switched_on()).await,
        Some(NEEDS_LIGHT_WALLET_BEHIND)
    );
    // The node itself is behind, or does not answer.
    assert_eq!(
        ready(light_node(Some(100), info(100, 0.5)), switched_on()).await,
        Some(NEEDS_LIGHT_NODE_SYNCED)
    );
    let silent = MockNodeRpc::new().with_light_wallet(LightWalletMock::watching(&[]));
    assert_eq!(
        ready(silent, switched_on()).await,
        Some(NEEDS_LIGHT_NODE_SYNCED)
    );
    // Synced, and the wallets at the tip.
    assert_eq!(
        ready(light_node(Some(100), info(100, 1.0)), switched_on()).await,
        None
    );
}

#[tokio::test]
async fn a_full_node_is_asked_nothing_by_the_light_rule() {
    let node = MockNodeRpc::new();
    assert_eq!(
        light::ready(&node, &HashMap::new(), PROFILE, Network::Regtest, 1_000).await,
        None
    );
    assert!(node.calls().is_empty());
}

#[test]
fn every_light_refusal_has_its_own_sentence() {
    use crate::exchange_io::env::{
        NEEDS_LIGHT_EXPLORER_SILENT, NEEDS_LIGHT_LOCK_NOT_WATCHED, NEEDS_LIGHT_NO_EXPLORER,
        NEEDS_NODE, NEEDS_SENDING_NODE,
    };
    let all = [
        NEEDS_LIGHT_SETTING,
        NEEDS_LIGHT_FIRST_SYNC,
        NEEDS_LIGHT_WALLET_BEHIND,
        NEEDS_LIGHT_NODE_SYNCED,
        NEEDS_LIGHT_NO_EXPLORER,
        NEEDS_LIGHT_EXPLORER_SILENT,
        NEEDS_LIGHT_LOCK_NOT_WATCHED,
        NEEDS_RECOVERY_PHRASE,
        NEEDS_NODE,
        NEEDS_LOCAL_NODE,
        NEEDS_SENDING_NODE,
    ];
    for (i, a) in all.iter().enumerate() {
        for b in &all[i + 1..] {
            assert_ne!(a, b);
        }
    }
}

// ------------------------------------------------------------ the watched lock

use super::exchange_fixture as fx;
use super::exchange_job_harness::{self as hx, Point, HNS, P};
use crate::exchange_io::job::{tick, Ctx};
use crate::exchange_io::meeting::MeetingPoint;
use crate::exchange_io::store;
use crate::noncustodial::exchange::engine::Role;
use crate::noncustodial::exchange::hns_htlc;
use crate::noncustodial::exchange::relay_msg::{self, Body, Side, TakeRequest};
use crate::noncustodial::exchange::terms::Terms;
use std::sync::Arc;

fn lock_address(t: &Terms) -> String {
    hns_htlc::lock_address(fx::NET, &t.hns_params().unwrap()).unwrap()
}

/// A tick of profile `p` at `now` over `msgs`, its node `node`.
async fn tick_with(
    c: &rusqlite::Connection,
    node: &MockNodeRpc,
    msgs: Vec<relay_msg::Envelope>,
    now: u64,
) -> Point {
    let point = Point::with(msgs);
    tick(&Ctx {
        node: Some(node as &dyn crate::noncustodial::node_rpc::NodeRpc),
        ..hx::ctx(c, Some(&point as &dyn MeetingPoint), now)
    })
    .await;
    point
}

/// A Buyer's take of 2,000 HNS of the Seller's offer `o` (the maker is us).
fn buyers_take(o: &store::OwnOffer) -> relay_msg::Envelope {
    let b = crate::noncustodial::exchange::keys::trade_keys(&fx::buyer_master(), fx::NET, 0, 0)
        .unwrap();
    hx::envelope(
        &relay_msg::new_relay_key(),
        &relay_msg::relay_pubkey_hex(&o.relay_key),
        &o.id,
        &hx::trade_id(0x21),
        Body::Take(TakeRequest {
            hns_amount: 2_000 * HNS,
            hns_pubkey: hex::encode(b.hns_pubkey),
            btc_pubkey: hex::encode(b.btc_pubkey),
            hash: Some(hex::encode(b.hash(&fx::NONCE))),
            start: fx::START,
        }),
    )
}

#[tokio::test(start_paused = true)]
async fn keeping_terms_watches_the_lock_address_before_anything_else() {
    // The maker answers a take: the lock address is watched, then the
    // trade is stored and answered.
    let o = hx::offer(Side::Sell);
    let c = hx::conn();
    hx::account(&c, &fx::seller_master());
    store::insert_offer(&c, P, &o, fx::START).unwrap();
    let wallet = LightWalletMock::watching(&[]);
    let node = MockNodeRpc::new().with_light_wallet(wallet.clone());
    let point = tick_with(&c, &node, vec![buyers_take(&o)], fx::START + 10).await;
    let t = hx::stored(&c, &hx::trade_id(0x21));
    let terms = t.terms.clone().expect("the maker kept its terms");
    assert_eq!(wallet.watched(), vec![lock_address(&terms)]);
    assert!(matches!(point.sent_bodies()[..], [Body::Accept { .. }]));
    // Watched with the terms: nothing to reread.
    assert!(wallet.rereads().is_empty());

    // A light wallet that cannot take the address: no trade, a decline.
    let c = hx::conn();
    hx::account(&c, &fx::seller_master());
    store::insert_offer(&c, P, &o, fx::START).unwrap();
    let wallet = LightWalletMock::watching(&[]);
    wallet
        .refuse_watch
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let node = MockNodeRpc::new().with_light_wallet(wallet.clone());
    let point = tick_with(&c, &node, vec![buyers_take(&o)], fx::START + 10).await;
    assert!(store::trade(&c, P, &hx::trade_id(0x21)).unwrap().is_none());
    match &point.sent_bodies()[..] {
        [Body::Decline { reason }] => assert!(reason.contains("lock"), "{reason}"),
        other => panic!("{other:?}"),
    }
}

/// A Seller who took a Buyer's offer, waiting for the maker's terms.
fn sellers_trade_waiting() -> (secp256k1::SecretKey, store::Trade, Terms) {
    let maker = relay_msg::new_relay_key();
    let me = relay_msg::new_relay_key();
    let mut o = hx::offer(Side::Buy);
    o.signed = relay_msg::Offer {
        maker_relay_pubkey: relay_msg::relay_pubkey_hex(&maker),
        ..o.signed.offer.clone()
    }
    .sign(&maker)
    .unwrap();
    let id = hx::trade_id(0x22);
    let terms = hx::terms_with(&me, &maker, &o.signed.offer.id(), &id);
    let mut t = hx::agreed(Role::Seller, &o.signed, me, &terms);
    t.terms = None;
    t.holdings = None;
    t.request = Some(TakeRequest {
        hns_amount: terms.hns_amount,
        hns_pubkey: terms.seller_hns_refund_pubkey.clone(),
        btc_pubkey: terms.seller_btc_claim_pubkey.clone(),
        hash: None,
        start: fx::START,
    });
    (maker, t, terms)
}

#[tokio::test(start_paused = true)]
async fn a_taker_keeps_the_makers_terms_only_once_the_lock_address_is_watched() {
    for refuse in [false, true] {
        let (maker, t, terms) = sellers_trade_waiting();
        let c = hx::conn();
        hx::account(&c, &fx::seller_master());
        store::insert_trade(&c, &t).unwrap();
        let wallet = LightWalletMock::watching(&[]);
        wallet
            .refuse_watch
            .store(refuse, std::sync::atomic::Ordering::SeqCst);
        let node = MockNodeRpc::new().with_light_wallet(wallet.clone());
        let answer = hx::envelope(
            &maker,
            &relay_msg::relay_pubkey_hex(&t.relay_key),
            &t.offer.offer.id(),
            &t.trade_id,
            Body::Accept {
                terms: Box::new(terms.clone()),
            },
        );
        tick_with(&c, &node, vec![answer], fx::START + 30).await;
        let kept = hx::stored(&c, &t.trade_id).terms;
        if refuse {
            assert!(kept.is_none(), "terms kept without a watched lock");
            assert!(wallet.watched().is_empty());
        } else {
            assert_eq!(kept.as_ref(), Some(&terms));
            assert_eq!(wallet.watched(), vec![lock_address(&terms)]);
            assert!(wallet.rereads().is_empty());
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_full_node_trade_watches_nothing() {
    let o = hx::offer(Side::Sell);
    let c = hx::conn();
    hx::account(&c, &fx::seller_master());
    store::insert_offer(&c, P, &o, fx::START).unwrap();
    let node = MockNodeRpc::new();
    tick_with(&c, &node, vec![buyers_take(&o)], fx::START + 10).await;
    assert!(hx::stored(&c, &hx::trade_id(0x21)).terms.is_some());
}

#[test]
fn the_reread_starts_below_the_trade_start() {
    use crate::exchange_io::light::reread_height;
    let t0 = 1_000_000;
    // An hour since the start: six ten-minute blocks, twice, and twelve more.
    assert_eq!(reread_height(1_000, t0, t0 + 3_600), 1_000 - (2 * 6 + 12));
    // A part of ten minutes counts as a whole block.
    assert_eq!(reread_height(1_000, t0, t0 + 601), 1_000 - (2 * 2 + 12));
    // A start ahead of this clock: still twelve blocks below the tip.
    assert_eq!(reread_height(1_000, t0, t0 - 50), 1_000 - 12);
    // Never below the genesis block.
    assert_eq!(reread_height(20, t0, t0 + 86_400), 0);
    assert_eq!(reread_height(-1, t0, t0), 0);
}

/// A Seller's trade with agreed terms and nothing committed, stored with no
/// light-mode record: as after a switch to light mode in mid-trade.
fn agreed_trade(c: &rusqlite::Connection) -> store::Trade {
    let t = fx::trade();
    let o = hx::offer(Side::Sell);
    let trade = hx::agreed(
        Role::Seller,
        &o.signed,
        relay_msg::new_relay_key(),
        &t.terms,
    );
    hx::store_trade(c, &trade);
    trade
}

fn tip_at(height: i64) -> BlockchainInfo {
    info(height, 1.0)
}

#[tokio::test(start_paused = true)]
async fn a_lock_address_added_late_is_reread_for_once() {
    let c = hx::conn();
    hx::account(&c, &fx::seller_master());
    let t = agreed_trade(&c);
    let terms = t.terms.clone().unwrap();
    let wallet = LightWalletMock::watching(&[]);
    let node = MockNodeRpc::new()
        .with_light_wallet(wallet.clone())
        .with_blockchain_info(tip_at(500));
    let now = terms.start + 3_600;
    tick_with(&c, &node, vec![], now).await;
    assert_eq!(wallet.watched(), vec![lock_address(&terms)]);
    assert_eq!(wallet.rereads(), vec![500 - (2 * 6 + 12)]);
    // The node is rereading: this step read nothing of the HNS chain.
    assert!(
        !node
            .calls()
            .iter()
            .any(|c| matches!(c, super::mock_node_rpc::RpcCall::TxsByAddress(_))),
        "{:?}",
        node.calls()
    );
    // Later steps find it watched and reread no more.
    tick_with(&c, &node, vec![], now + 600).await;
    assert_eq!(wallet.rereads().len(), 1);
    // A light wallet made again loses the address: it is added back, and
    // this trade has had its reread.
    wallet.watched.lock().unwrap().clear();
    tick_with(&c, &node, vec![], now + 1_200).await;
    assert_eq!(wallet.watched(), vec![lock_address(&terms)]);
    assert_eq!(wallet.rereads().len(), 1);
    assert!(store::light_marks(&c, P, &t.trade_id).unwrap().reread_at == Some(now));
}

#[tokio::test(start_paused = true)]
async fn a_lock_address_watched_with_its_terms_is_not_reread_for() {
    let c = hx::conn();
    hx::account(&c, &fx::seller_master());
    let t = agreed_trade(&c);
    let terms = t.terms.clone().unwrap();
    store::mark_light_watched(&c, P, &t.trade_id, terms.start).unwrap();
    let wallet = LightWalletMock::watching(&[&lock_address(&terms)]);
    let node = MockNodeRpc::new()
        .with_light_wallet(wallet.clone())
        .with_blockchain_info(tip_at(500));
    tick_with(&c, &node, vec![], terms.start + 3_600).await;
    assert!(wallet.rereads().is_empty());
}

// ------------------------------------------------------------ what counts as seen

use crate::exchange_io::hns_observe::observe;
use crate::noncustodial::tx::{Outpoint, Transaction};

fn claim_of(f: &fx::Trade) -> Transaction {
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
}

/// `txs` (bytes, height; -1 unconfirmed) at the lock address, tip 100, as a
/// full node with its indexes or as a light-mode client shows them.
fn chain(light: bool, txs: &[(&Transaction, i64)]) -> MockNodeRpc {
    let entries = txs
        .iter()
        .map(|(t, h)| serde_json::json!({ "hex": t.to_hex(), "height": h }))
        .collect();
    let base = MockNodeRpc::new()
        .with_node_status(super::mock_node_rpc::node_status_with_indexes(true, true))
        .with_blockchain_info(BlockchainInfo {
            blocks: 100,
            chain: Some("regtest".into()),
            mediantime: Some(fx::START),
            ..Default::default()
        })
        .with_txs_by_address(entries);
    if light {
        base.with_light_wallet(LightWalletMock::watching(&[]))
    } else {
        base
    }
}

#[tokio::test]
async fn the_light_wallet_view_of_a_lock_is_the_full_nodes_view() {
    let f = fx::trade();
    let claim = claim_of(&f);
    for txs in [
        vec![(&f.hns_funding, 90)],
        vec![(&f.hns_funding, 90), (&claim, 95)],
    ] {
        let full = observe(&chain(false, &txs), &f.terms, None, false)
            .await
            .unwrap();
        let light = observe(&chain(true, &txs), &f.terms, None, false)
            .await
            .unwrap();
        assert_eq!(light, full);
        assert!(light.lock.is_some());
    }
}

#[tokio::test]
async fn an_unconfirmed_lock_in_the_light_wallet_is_no_lock() {
    let f = fx::trade();
    let claim = claim_of(&f);
    // The lock in the mempool: a full node shows it, light mode does not.
    let full = observe(
        &chain(false, &[(&f.hns_funding, -1)]),
        &f.terms,
        None,
        false,
    )
    .await
    .unwrap();
    assert!(full.lock.is_some());
    let light = observe(&chain(true, &[(&f.hns_funding, -1)]), &f.terms, None, false)
        .await
        .unwrap();
    assert!(light.lock.is_none(), "{light:?}");
    assert!(!light.mismatched_payment);
    // A claim in the mempool is no spend, but its secret counts: it hashes
    // to the trade's hash wherever it is seen.
    let light = observe(
        &chain(true, &[(&f.hns_funding, 90), (&claim, -1)]),
        &f.terms,
        None,
        false,
    )
    .await
    .unwrap();
    let lock = light.lock.expect("the mined lock");
    assert!(lock.spend.is_none(), "an unmined claim is no spend");
    assert_eq!(light.revealed, Some(f.secret()));
}

// ------------------------------------------------------------ sending

use super::exchange_job_harness::BlindBtc;
use super::mock_node_rpc::RpcCall;
use crate::exchange_io::btc_source::BtcSource;
use crate::exchange_io::runner::{self, HnsIo};
use crate::noncustodial::exchange::engine::SpendKind;
use crate::noncustodial::rpc::LIGHT_TX_UNSEEN;

fn sends(n: &MockNodeRpc) -> Vec<String> {
    n.calls_matching(|c| matches!(c, RpcCall::SendRawTransaction(_)))
        .into_iter()
        .map(|c| match c {
            RpcCall::SendRawTransaction(hex) => hex,
            _ => unreachable!(),
        })
        .collect()
}

fn blind(mtp: u64) -> Vec<Box<dyn BtcSource>> {
    vec![Box::new(BlindBtc {
        mtp,
        ..Default::default()
    })]
}

/// The light wallet's record of a transaction it has in its history but in
/// no block (`SpvWallet::raw_transaction`).
fn unmined(tx: &Transaction) -> serde_json::Value {
    serde_json::json!({ "txid": tx.txid(), "hex": tx.to_hex(), "blockhash": null, "height": -1, "confirmations": 0 })
}

#[tokio::test]
async fn a_claim_the_wallet_has_not_seen_mined_is_sent_again() {
    let f = fx::trade();
    let claim = claim_of(&f);
    let s = HashMap::new();
    let p = fx::policy();
    let mut h = f.buyer();
    h.sent.hns_claim_at = Some(fx::START);
    // The lock is mined; the claim is in the wallet, in no block.
    let node = chain(true, &[(&f.hns_funding, 90), (&claim, -1)])
        .with_raw_transaction(unmined(&claim))
        .with_send_raw_transaction(claim.txid());
    let io = HnsIo {
        node: &node,
        settings: &s,
        network: fx::NET,
    };
    let rep = runner::run_step(Some(&io), &blind(fx::START), &mut h, fx::START + 60, &p).await;
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    assert_eq!(sends(&node), vec![claim.to_hex()]);
    // In a block, it is not sent again.
    let mined = serde_json::json!({ "txid": claim.txid(), "blockhash": "00aa", "height": 95 });
    let node = chain(true, &[(&f.hns_funding, 90)]).with_raw_transaction(mined);
    let io = HnsIo {
        node: &node,
        settings: &s,
        network: fx::NET,
    };
    runner::run_step(Some(&io), &blind(fx::START), &mut h, fx::START + 120, &p).await;
    assert!(sends(&node).is_empty());
}

#[tokio::test]
async fn a_send_of_unknown_fate_is_not_an_error() {
    let f = fx::trade();
    let s = HashMap::new();
    let p = fx::policy();
    // The Seller's lock is mined and its refund time is open.
    let mut h = f.seller();
    let mtp = f.terms.hns_refund_time + 10_000;
    let node = MockNodeRpc::new()
        .with_node_status(super::mock_node_rpc::node_status_with_indexes(true, true))
        .with_blockchain_info(BlockchainInfo {
            blocks: 100,
            chain: Some("regtest".into()),
            mediantime: Some(mtp),
            ..Default::default()
        })
        .with_txs_by_address(vec![
            serde_json::json!({ "hex": f.hns_funding.to_hex(), "height": 90 }),
        ])
        .with_light_wallet(LightWalletMock::watching(&[]))
        .with_raw_transaction_err(LIGHT_TX_UNSEEN)
        .with_send_raw_transaction("00".repeat(32));
    let io = HnsIo {
        node: &node,
        settings: &s,
        network: fx::NET,
    };
    let now = mtp;
    let rep = runner::run_step(Some(&io), &blind(mtp), &mut h, now, &p).await;
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    assert_eq!(sends(&node), vec![h.hns_refund_hex.clone().unwrap()]);
    assert_eq!(h.sent.hns_refund_at, Some(now));
    assert_eq!(rep.sent, vec![SpendKind::HnsRefund]);
}

/// A trade with no record of its watch was not known to be followed when
/// its terms were kept, even if the light wallet follows the address now
/// (it may have been added after the lock was mined): it is reread for.
#[tokio::test(start_paused = true)]
async fn a_lock_address_watched_without_a_record_is_reread_for() {
    let c = hx::conn();
    hx::account(&c, &fx::seller_master());
    let t = agreed_trade(&c);
    let terms = t.terms.clone().unwrap();
    let wallet = LightWalletMock::watching(&[&lock_address(&terms)]);
    let node = MockNodeRpc::new()
        .with_light_wallet(wallet.clone())
        .with_blockchain_info(tip_at(500));
    tick_with(&c, &node, vec![], terms.start + 600).await;
    assert_eq!(wallet.rereads(), vec![500 - (2 + 12)]);
}

// ------------------------------------------------------------ security review

/// A Buyer that committed on a full node and then switched to light mode:
/// the background step must not reveal on the SPV node's word alone. Its
/// lock reads as unconfirmed, so it waits, and refunds BTC as any trade
/// whose lock was never confirmed.
#[tokio::test]
async fn a_buyer_in_light_mode_never_reveals_on_the_spv_nodes_word() {
    let f = fx::trade();
    let s = HashMap::new();
    let p = fx::policy();
    let mut h = f.buyer();
    let node = chain(true, &[(&f.hns_funding, 50)]).with_send_raw_transaction("00".repeat(32));
    let io = HnsIo {
        node: &node,
        settings: &s,
        network: fx::NET,
    };
    let rep = runner::run_step(Some(&io), &blind(fx::START), &mut h, fx::START + 60, &p).await;
    assert!(sends(&node).is_empty(), "revealed on the SPV node's word");
    assert_eq!(h.sent.hns_claim_at, None);
    assert!(
        matches!(
            rep.step.status,
            crate::noncustodial::exchange::engine::Status::AwaitingHnsLock {
                confirmations: 0,
                ..
            }
        ),
        "{:?}",
        rep.step.status
    );
    // The same chain on a full node reveals.
    let full = chain(false, &[(&f.hns_funding, 50)])
        .with_raw_transaction_not_found()
        .with_send_raw_transaction("00".repeat(32));
    let io = HnsIo {
        node: &full,
        settings: &s,
        network: fx::NET,
    };
    let mut h = f.buyer();
    runner::run_step(Some(&io), &blind(fx::START), &mut h, fx::START + 60, &p).await;
    assert_eq!(h.sent.hns_claim_at, Some(fx::START + 60));
}

/// A reread that the node refuses leaves the trade unrecorded as watched, so
/// the next step asks again; one trade's failure does not stop the others.
#[tokio::test(start_paused = true)]
async fn a_reread_the_node_refused_is_asked_again() {
    let c = hx::conn();
    hx::account(&c, &fx::seller_master());
    let t = agreed_trade(&c);
    let terms = t.terms.clone().unwrap();
    let wallet = LightWalletMock::watching(&[]);
    // No tip: the reread cannot be placed.
    let silent = MockNodeRpc::new().with_light_wallet(wallet.clone());
    tick_with(&c, &silent, vec![], terms.start + 600).await;
    assert!(wallet.rereads().is_empty());
    assert_eq!(
        store::light_marks(&c, P, &t.trade_id).unwrap(),
        store::LightMarks::default()
    );
    let node = MockNodeRpc::new()
        .with_light_wallet(wallet.clone())
        .with_blockchain_info(tip_at(500));
    tick_with(&c, &node, vec![], terms.start + 600).await;
    assert_eq!(wallet.rereads().len(), 1);
    let marks = store::light_marks(&c, P, &t.trade_id).unwrap();
    assert!(marks.watched_at.is_some() && marks.reread_at.is_some());
}

// ------------------------------------------------------------ review of step 2

/// During a reread the SPV node's own chain is reset to the reread's height
/// (`wallet/nodeclient.js` `rescan`, `blockchain/chain.js` `reset`): its
/// blocks, its headers and its wallets' height agree and its progress stays
/// high. Light mode is not ready until the node is back at the tip it had
/// when the step asked for the reread.
#[tokio::test(start_paused = true)]
async fn light_mode_is_not_ready_until_the_node_is_back_from_a_reread() {
    let c = hx::conn();
    hx::account(&c, &fx::seller_master());
    let t = agreed_trade(&c);
    let wallet = LightWalletMock::watching(&[]);
    *wallet.height.lock().unwrap() = Some(500);
    let node = MockNodeRpc::new()
        .with_light_wallet(wallet.clone())
        .with_blockchain_info(tip_at(500));
    tick_with(&c, &node, vec![], t.terms.as_ref().unwrap().start + 600).await;
    assert_eq!(wallet.rereads().len(), 1);
    let mut s = crate::db::queries::get_settings(&c).unwrap();
    s.extend(switched_on());
    // Rolled back to the reread's height: node, headers and wallets agree.
    let rolled_back = light_node(Some(486), info(486, 1.0));
    assert_eq!(
        light::ready(&rolled_back, &s, PROFILE, Network::Regtest, 1_000).await,
        Some(NEEDS_LIGHT_WALLET_BEHIND)
    );
    let back = light_node(Some(500), info(500, 1.0));
    assert_eq!(
        light::ready(&back, &s, PROFILE, Network::Regtest, 1_000).await,
        None
    );
}

/// Several trades added late in one step: one reread, from the lowest of
/// their heights, recorded on each.
#[tokio::test(start_paused = true)]
async fn several_late_trades_share_one_reread() {
    let c = hx::conn();
    hx::account(&c, &fx::seller_master());
    let a = agreed_trade(&c);
    let mut b = a.clone();
    b.trade_id = hx::trade_id(0x77);
    let mut bt = b.terms.clone().unwrap();
    bt.start -= 3_600;
    b.terms = Some(bt);
    hx::store_trade(&c, &b);
    let wallet = LightWalletMock::watching(&[]);
    let node = MockNodeRpc::new()
        .with_light_wallet(wallet.clone())
        .with_blockchain_info(tip_at(500));
    let now = a.terms.as_ref().unwrap().start + 600;
    tick_with(&c, &node, vec![], now).await;
    // b started an hour earlier: 2 × 7 + 12 below the tip.
    assert_eq!(wallet.rereads(), vec![500 - (2 * 7 + 12)]);
    for id in [&a.trade_id, &b.trade_id] {
        assert_eq!(store::light_marks(&c, P, id).unwrap().reread_at, Some(now));
    }
}

#[test]
fn a_light_mode_refusal_replaces_an_available_exchange_only() {
    use crate::commands::exchange::{with_light_readiness, LightReadiness};
    let node = |r: &'static str| LightReadiness {
        node: Some(r),
        start: None,
    };
    let o = |available: bool, refusal: Option<&str>| crate::commands::exchange::ExchangeOverview {
        network: "regtest".into(),
        available,
        refusal: refusal.map(str::to_owned),
        enabled: true,
        relay_url: String::new(),
        watchtower_url: None,
        btc_sources: vec![],
        btc_network: "regtest".into(),
        bitcoind_auth_set: false,
        nostr_relays: vec![],
        default_nostr_relays: vec![],
        meeting_point: "none".into(),
        trade_min_sats: 1,
        trade_max_sats: 2,
        start_refusal: None,
    };
    let r = with_light_readiness(o(true, None), node(NEEDS_LIGHT_NODE_SYNCED));
    assert!(!r.available);
    assert_eq!(r.refusal.as_deref(), Some(NEEDS_LIGHT_NODE_SYNCED));
    // The node rule's own refusal stays the one shown.
    let r = with_light_readiness(
        o(false, Some(NEEDS_LIGHT_SETTING)),
        node(NEEDS_LIGHT_NODE_SYNCED),
    );
    assert_eq!(r.refusal.as_deref(), Some(NEEDS_LIGHT_SETTING));
    assert!(with_light_readiness(o(true, None), LightReadiness::default()).available);
    // A silent explorer refuses only starting a trade.
    let r = with_light_readiness(
        o(true, None),
        LightReadiness {
            node: None,
            start: Some(NEEDS_LIGHT_EXPLORER_SILENT),
        },
    );
    assert!(r.available);
    assert_eq!(
        r.start_refusal.as_deref(),
        Some(NEEDS_LIGHT_EXPLORER_SILENT)
    );
    // An unavailable exchange says its own refusal, not the explorer's.
    let r = with_light_readiness(
        o(true, None),
        LightReadiness {
            node: Some(NEEDS_LIGHT_NODE_SYNCED),
            start: Some(NEEDS_LIGHT_EXPLORER_SILENT),
        },
    );
    assert_eq!(r.start_refusal, None);
}

/// The sync step's node: the node rule, then light mode's readiness; a node
/// that fails either is not used, and in light mode the meeting point waits
/// too, so no terms are kept without a watched lock.
#[tokio::test]
async fn the_step_runs_without_a_light_node_that_is_not_ready() {
    use crate::exchange_io::env::step_node;
    let off = light_node(Some(100), info(100, 1.0));
    assert_eq!(
        step_node(
            "mnemonic_hot",
            &off,
            &HashMap::new(),
            PROFILE,
            Network::Regtest,
            1_000
        )
        .await
        .err(),
        Some(NEEDS_LIGHT_SETTING)
    );
    assert!(off.calls().is_empty());
    let behind = light_node(Some(40), info(100, 1.0));
    assert_eq!(
        step_node(
            "mnemonic_hot",
            &behind,
            &switched_on(),
            PROFILE,
            Network::Regtest,
            1_000
        )
        .await
        .err(),
        Some(NEEDS_LIGHT_WALLET_BEHIND)
    );
    let ready = light_node(Some(100), info(100, 1.0));
    assert!(step_node(
        "mnemonic_hot",
        &ready,
        &switched_on(),
        PROFILE,
        Network::Regtest,
        1_000
    )
    .await
    .is_ok());
    let full = MockNodeRpc::new();
    assert!(step_node(
        "mnemonic_hot",
        &full,
        &HashMap::new(),
        PROFILE,
        Network::Regtest,
        1_000
    )
    .await
    .is_ok());
}

/// A late trade whose reread could not be asked: its wallet lacks the blocks
/// from before its address was watched, so the step reads nothing of HNS.
#[tokio::test(start_paused = true)]
async fn a_step_whose_reread_was_not_asked_reads_nothing_of_hns() {
    let c = hx::conn();
    hx::account(&c, &fx::seller_master());
    let t = agreed_trade(&c);
    let wallet = LightWalletMock::watching(&[]);
    wallet
        .refuse_reread
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let node = chain(true, &[]).with_light_wallet(wallet.clone());
    tick_with(&c, &node, vec![], t.terms.as_ref().unwrap().start + 600).await;
    assert!(wallet.rereads().is_empty());
    assert!(
        !node
            .calls()
            .iter()
            .any(|c| matches!(c, super::mock_node_rpc::RpcCall::TxsByAddress(_))),
        "{:?}",
        node.calls()
    );
}

// ------------------------------------------------------------ explorer agreement

use crate::exchange_io::env::{
    EXPLORER_NOT_CONFIRMING, NEEDS_LIGHT_EXPLORER_SILENT, NEEDS_LIGHT_LOCK_NOT_WATCHED,
    NEEDS_LIGHT_NO_EXPLORER,
};
use crate::exchange_io::light::LockExplorer;

/// An explorer that names a block for some transactions, or is silent.
#[derive(Default)]
struct FakeExplorer {
    blocks: std::sync::Mutex<HashMap<String, (String, i64)>>,
    silent: bool,
    asked: std::sync::Mutex<Vec<String>>,
    pays: std::sync::Mutex<Vec<(String, String)>>,
    listed: std::sync::Mutex<Vec<(String, i64, u64)>>,
}

impl FakeExplorer {
    fn naming(txid: &str, block: &str, height: i64) -> FakeExplorer {
        let e = FakeExplorer::default();
        e.blocks
            .lock()
            .unwrap()
            .insert(txid.to_owned(), (block.to_owned(), height));
        e
    }
    fn paying(self, txid: &str, address: &str) -> FakeExplorer {
        self.pays
            .lock()
            .unwrap()
            .push((txid.to_owned(), address.to_owned()));
        self
    }
    /// Lists `txs` (txid, height) on the lock address, the tip at 100 by
    /// the explorer's own count.
    fn listing(txs: &[(&str, i64)]) -> FakeExplorer {
        let e = FakeExplorer::default();
        *e.listed.lock().unwrap() = txs
            .iter()
            .map(|(t, h)| {
                (
                    t.to_string(),
                    *h,
                    if *h < 0 { 0 } else { (100 - *h + 1) as u64 },
                )
            })
            .collect();
        e
    }
    fn silent() -> FakeExplorer {
        FakeExplorer {
            silent: true,
            ..Default::default()
        }
    }
    fn asked(&self) -> usize {
        self.asked.lock().unwrap().len()
    }
}

#[async_trait::async_trait]
impl LockExplorer for FakeExplorer {
    async fn tx_block(&self, txid: &str) -> Result<Option<(String, i64)>, crate::error::AppError> {
        self.asked.lock().unwrap().push(txid.to_owned());
        if self.silent {
            return Err(crate::error::AppError::Other(
                "the explorer does not answer".into(),
            ));
        }
        Ok(self.blocks.lock().unwrap().get(txid).cloned())
    }
    async fn answers(&self) -> bool {
        !self.silent
    }
    async fn address_txs(
        &self,
        _address: &str,
    ) -> Result<Vec<(String, i64, u64)>, crate::error::AppError> {
        if self.silent {
            return Err(crate::error::AppError::Other(
                "the explorer does not answer".into(),
            ));
        }
        Ok(self.listed.lock().unwrap().clone())
    }
    async fn tx_pays(&self, txid: &str, address: &str) -> Result<bool, crate::error::AppError> {
        if self.silent {
            return Err(crate::error::AppError::Other(
                "the explorer does not answer".into(),
            ));
        }
        Ok(self
            .pays
            .lock()
            .unwrap()
            .iter()
            .any(|(t, a)| t == txid && a == address))
    }
}

#[tokio::test]
async fn a_network_without_an_explorer_is_refused() {
    assert_eq!(
        light::explorer_refusal(None).await,
        Some(NEEDS_LIGHT_NO_EXPLORER)
    );
    assert_eq!(
        light::explorer_refusal(Some(&FakeExplorer::silent())).await,
        Some(NEEDS_LIGHT_EXPLORER_SILENT)
    );
    assert_eq!(
        light::explorer_refusal(Some(&FakeExplorer::default())).await,
        None
    );
    // Regtest has no explorer of its own: light mode there needs one named.
    assert!(light::explorer(&HashMap::new(), Network::Regtest).is_none());
    assert!(light::explorer(&HashMap::new(), Network::Main).is_some());
}

#[tokio::test]
async fn the_buyers_commit_is_refused_while_the_explorer_is_silent() {
    let f = fx::trade();
    let node = MockNodeRpc::new().with_light_wallet(LightWalletMock::watching(&[]));
    for (e, why) in [
        (None, NEEDS_LIGHT_NO_EXPLORER),
        (Some(FakeExplorer::silent()), NEEDS_LIGHT_EXPLORER_SILENT),
    ] {
        assert_eq!(
            light::ready_to_commit(
                &node,
                e.as_ref().map(|e| e as &dyn LockExplorer),
                Role::Buyer,
                &f.terms
            )
            .await,
            Some(why)
        );
    }
    // A Seller's Commit asks the explorer nothing; nor does a full node.
    let silent = FakeExplorer::silent();
    assert_eq!(
        light::ready_to_commit(&node, Some(&silent), Role::Seller, &f.terms).await,
        None
    );
    assert_eq!(
        light::ready_to_commit(&MockNodeRpc::new(), None, Role::Buyer, &f.terms).await,
        None
    );
}

#[tokio::test(start_paused = true)]
async fn the_buyers_commit_is_refused_until_the_lock_address_is_watched() {
    let f = fx::trade();
    let wallet = LightWalletMock::watching(&[]);
    wallet
        .refuse_watch
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let node = MockNodeRpc::new().with_light_wallet(wallet.clone());
    let e = FakeExplorer::default();
    assert_eq!(
        light::ready_to_commit(&node, Some(&e), Role::Buyer, &f.terms).await,
        Some(NEEDS_LIGHT_LOCK_NOT_WATCHED)
    );
    wallet
        .refuse_watch
        .store(false, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        light::ready_to_commit(&node, Some(&e), Role::Buyer, &f.terms).await,
        None
    );
    assert_eq!(wallet.watched(), vec![lock_address(&f.terms)]);
}

/// A light-mode Buyer's step over a mined lock (height 90, block `b90` in
/// the light wallet), with `explorer`.
async fn buyers_step(
    explorer: Option<&dyn LockExplorer>,
) -> (
    crate::exchange_io::runner::StepReport,
    MockNodeRpc,
    crate::noncustodial::exchange::engine::Holdings,
) {
    let f = fx::trade();
    let s = HashMap::new();
    let p = fx::policy();
    let mut h = f.buyer();
    let lock = f.hns_funding.txid();
    let node = chain(true, &[(&f.hns_funding, 90)])
        .with_raw_transaction_by_txid(move |txid| {
            if txid == lock {
                Ok(serde_json::json!({ "txid": txid, "blockhash": "b90", "height": 90 }))
            } else {
                Err(crate::error::AppError::Rpc(
                    crate::noncustodial::rpc::LIGHT_TX_UNSEEN.into(),
                ))
            }
        })
        .with_send_raw_transaction("00".repeat(32));
    let io = HnsIo {
        node: &node,
        settings: &s,
        network: fx::NET,
    };
    let rep = runner::run_step_with(
        Some(&io),
        explorer,
        &blind(fx::START),
        &mut h,
        fx::START + 60,
        &p,
    )
    .await;
    (rep, node, h)
}

#[tokio::test]
async fn no_reveal_while_the_explorer_is_silent() {
    for e in [
        None,
        Some(FakeExplorer::silent()),
        Some(FakeExplorer::default()),
    ] {
        let (rep, node, h) = buyers_step(e.as_ref().map(|e| e as &dyn LockExplorer)).await;
        assert!(sends(&node).is_empty());
        assert_eq!(h.sent.hns_claim_at, None);
        assert!(
            rep.errors.contains(&EXPLORER_NOT_CONFIRMING.to_owned()),
            "{:?}",
            rep.errors
        );
        assert!(matches!(
            rep.step.status,
            crate::noncustodial::exchange::engine::Status::AwaitingHnsLock {
                confirmations: 0,
                ..
            }
        ));
    }
}

#[tokio::test]
async fn no_reveal_when_the_explorer_names_another_block() {
    let f = fx::trade();
    for (block, height) in [("b91", 90), ("b90", 91)] {
        let e = FakeExplorer::naming(&f.hns_funding.txid(), block, height);
        let (rep, node, _) = buyers_step(Some(&e)).await;
        assert!(sends(&node).is_empty(), "{block} {height}");
        assert!(rep.errors.contains(&EXPLORER_NOT_CONFIRMING.to_owned()));
    }
}

#[tokio::test]
async fn a_reveal_once_node_and_explorer_name_the_same_block() {
    let f = fx::trade();
    let e = FakeExplorer::naming(&f.hns_funding.txid(), "b90", 90);
    let (rep, node, h) = buyers_step(Some(&e)).await;
    assert_eq!(
        sends(&node),
        vec![claim_of(&f).to_hex()],
        "{:?}",
        rep.errors
    );
    assert!(h.sent.hns_claim_at.is_some());
    assert_eq!(e.asked(), 1);
}

#[tokio::test]
async fn a_full_node_trade_asks_the_explorer_nothing() {
    let f = fx::trade();
    let s = HashMap::new();
    let p = fx::policy();
    let mut h = f.buyer();
    let node = chain(false, &[(&f.hns_funding, 90)])
        .with_raw_transaction_not_found()
        .with_send_raw_transaction("00".repeat(32));
    let io = HnsIo {
        node: &node,
        settings: &s,
        network: fx::NET,
    };
    let e = FakeExplorer::silent();
    runner::run_step_with(
        Some(&io),
        Some(&e),
        &blind(fx::START),
        &mut h,
        fx::START + 60,
        &p,
    )
    .await;
    assert_eq!(e.asked(), 0);
    assert!(
        h.sent.hns_claim_at.is_some(),
        "a full node reveals on its own word"
    );
}

/// A light-mode Buyer's committed trade whose Seller announced its lock.
fn buyers_trade_with_announced_lock(c: &rusqlite::Connection, f: &fx::Trade) -> store::Trade {
    let o = hx::offer(Side::Sell);
    let mut t = hx::agreed(Role::Buyer, &o.signed, relay_msg::new_relay_key(), &f.terms);
    t.holdings = Some(f.buyer());
    t.hns_lock = Some((f.hns_funding.txid(), 0));
    hx::store_trade(c, &t);
    store::mark_light_watched(c, P, &t.trade_id, f.terms.start).unwrap();
    t
}

#[tokio::test(start_paused = true)]
async fn an_announced_lock_the_node_missed_is_reread_for_and_not_more_than_twice_an_hour() {
    let f = fx::trade();
    let c = hx::conn();
    hx::account(&c, &fx::buyer_master());
    buyers_trade_with_announced_lock(&c, &f);
    let wallet = LightWalletMock::watching(&[&lock_address(&f.terms)]);
    // The light wallet does not have the lock in a block.
    let node = chain(true, &[])
        .with_light_wallet(wallet.clone())
        .with_raw_transaction_err(crate::noncustodial::rpc::LIGHT_TX_UNSEEN);
    let point = Point::default();
    let at = |now: u64| {
        let ctx = Ctx {
            node: Some(&node as &dyn crate::noncustodial::node_rpc::NodeRpc),
            ..hx::ctx(&c, Some(&point as &dyn MeetingPoint), now)
        };
        ctx
    };
    let t0 = f.terms.start;
    // The explorer shows it one block deep (tip 100): not yet.
    let shallow = FakeExplorer::naming(&f.hns_funding.txid(), "b100", 100);
    crate::exchange_io::job::tick_with(&at(t0 + 600), Some(&shallow)).await;
    assert!(wallet.rereads().is_empty());
    // Two blocks deep, but not paying this trade's lock: the Seller's word
    // names some other mined transaction, and nothing is reread.
    let elsewhere = FakeExplorer::naming(&f.hns_funding.txid(), "b99", 99)
        .paying(&f.hns_funding.txid(), "rs1qsomewhereelse");
    crate::exchange_io::job::tick_with(&at(t0 + 600), Some(&elsewhere)).await;
    assert!(wallet.rereads().is_empty());
    // Two blocks deep and paying the lock: the node rereads from below the
    // trade start.
    let deep = FakeExplorer::naming(&f.hns_funding.txid(), "b99", 99)
        .paying(&f.hns_funding.txid(), &lock_address(&f.terms));
    crate::exchange_io::job::tick_with(&at(t0 + 600), Some(&deep)).await;
    assert_eq!(wallet.rereads(), vec![100 - (2 + 12)]);
    // Not again within thirty minutes; again after them.
    crate::exchange_io::job::tick_with(&at(t0 + 600 + 29 * 60), Some(&deep)).await;
    assert_eq!(wallet.rereads().len(), 1);
    crate::exchange_io::job::tick_with(&at(t0 + 600 + 31 * 60), Some(&deep)).await;
    assert_eq!(wallet.rereads().len(), 2);
    // A silent explorer starts none.
    crate::exchange_io::job::tick_with(&at(t0 + 600 + 70 * 60), Some(&FakeExplorer::silent()))
        .await;
    assert_eq!(wallet.rereads().len(), 2);
}

// ------------------------------------------------------------ the spend alarm

use crate::exchange_io::job::Event;
use crate::noncustodial::exchange::engine::{Attention, Chain, Status};

/// A light-mode Seller's committed trade whose lock is mined (height 90) in
/// its light wallet, the refund far ahead.
fn sellers_open_trade(c: &rusqlite::Connection, f: &fx::Trade) -> store::Trade {
    let o = hx::offer(Side::Sell);
    let mut t = hx::agreed(
        Role::Seller,
        &o.signed,
        relay_msg::new_relay_key(),
        &f.terms,
    );
    t.holdings = Some(f.seller());
    t.hns_lock = Some((f.hns_funding.txid(), 0));
    hx::store_trade(c, &t);
    store::mark_light_watched(c, P, &t.trade_id, f.terms.start).unwrap();
    t
}

/// The Seller's light node: the lock mined at 90, whatever else `wallet_has`.
fn sellers_node(
    f: &fx::Trade,
    wallet_has: &[(&Transaction, i64)],
    w: Arc<LightWalletMock>,
) -> MockNodeRpc {
    let mut txs = vec![(&f.hns_funding, 90)];
    txs.extend_from_slice(wallet_has);
    let mined: Vec<String> = txs
        .iter()
        .filter(|(_, h)| *h >= 0)
        .map(|(t, _)| t.txid())
        .collect();
    // The wallets have read up to the node's tip (100): back from a reread.
    *w.height.lock().unwrap() = Some(100);
    chain(true, &txs)
        .with_light_wallet(w)
        .with_raw_transaction_by_txid(move |txid| {
            if mined.contains(&txid) {
                Ok(serde_json::json!({ "txid": txid, "blockhash": "b", "height": 90 }))
            } else {
                Err(crate::error::AppError::Rpc(
                    crate::noncustodial::rpc::LIGHT_TX_UNSEEN.into(),
                ))
            }
        })
}

async fn tick_seller(
    c: &rusqlite::Connection,
    node: &MockNodeRpc,
    explorer: &FakeExplorer,
    now: u64,
) -> crate::exchange_io::job::TickReport {
    let point = Point::default();
    crate::exchange_io::job::tick_with(
        &Ctx {
            node: Some(node as &dyn crate::noncustodial::node_rpc::NodeRpc),
            ..hx::ctx(c, Some(&point as &dyn MeetingPoint), now)
        },
        Some(explorer),
    )
    .await
}

#[tokio::test(start_paused = true)]
async fn a_spend_only_the_explorer_shows_starts_a_reread() {
    let f = fx::trade();
    let c = hx::conn();
    hx::account(&c, &fx::seller_master());
    let t = sellers_open_trade(&c, &f);
    let w = LightWalletMock::watching(&[&lock_address(&f.terms)]);
    let node = sellers_node(&f, &[], w.clone());
    let claim = claim_of(&f).txid();
    let e = FakeExplorer::listing(&[(&claim, 95), (&f.hns_funding.txid(), 90)]);
    let now = fx::START + 60;
    tick_seller(&c, &node, &e, now).await;
    assert_eq!(w.rereads(), vec![100 - (2 + 12)]);
    let st = hx::stored(&c, &t.trade_id);
    assert!(
        matches!(st.status, Some(Status::AwaitingReveal { .. })),
        "{:?}",
        st.status
    );
    assert_eq!(
        store::light_marks(&c, P, &t.trade_id)
            .unwrap()
            .alarm_reread_at,
        Some(now)
    );
}

#[tokio::test(start_paused = true)]
async fn a_spend_still_missing_after_the_reread_needs_attention_and_notifies_once() {
    let f = fx::trade();
    let c = hx::conn();
    hx::account(&c, &fx::seller_master());
    let t = sellers_open_trade(&c, &f);
    let w = LightWalletMock::watching(&[&lock_address(&f.terms)]);
    let node = sellers_node(&f, &[], w.clone());
    let claim = claim_of(&f).txid();
    let e = FakeExplorer::listing(&[(&claim, 95), (&f.hns_funding.txid(), 90)]);
    tick_seller(&c, &node, &e, fx::START + 60).await;
    let r = tick_seller(&c, &node, &e, fx::START + 120).await;
    let st = hx::stored(&c, &t.trade_id);
    assert_eq!(
        st.status,
        Some(Status::NeedsAttention {
            reason: Attention::SpendNotShown,
            chain: Chain::Hns
        })
    );
    assert_eq!(
        r.events,
        vec![Event::SpendNotShown {
            trade_id: t.trade_id.clone(),
            claim_by: f.terms.btc_refund_time
        }]
    );
    let (_, body) = crate::exchange_io::job::event_text(&r.events[0]);
    assert!(body.contains("has not received"), "{body}");
    // One notification, not one per sync; one reread too.
    let r = tick_seller(&c, &node, &e, fx::START + 180).await;
    assert!(r.events.is_empty(), "{:?}", r.events);
    assert_eq!(w.rereads().len(), 1);

    // The reread brings the claim: the alarm ends and the Seller claims.
    let node = sellers_node(&f, &[(&claim_of(&f), 95)], w.clone());
    tick_seller(&c, &node, &e, fx::START + 240).await;
    let st = hx::stored(&c, &t.trade_id);
    assert!(
        matches!(st.status, Some(Status::Claiming { .. })),
        "{:?}",
        st.status
    );
    assert_eq!(
        store::light_marks(&c, P, &t.trade_id)
            .unwrap()
            .alarm_reread_at,
        None
    );
}

#[tokio::test(start_paused = true)]
async fn no_alarm_while_node_and_explorer_show_the_same() {
    let f = fx::trade();
    let claim = claim_of(&f).txid();
    for e in [
        FakeExplorer::listing(&[(&f.hns_funding.txid(), 90)]),
        // A spend in no block yet is no spend.
        FakeExplorer::listing(&[(&claim, -1), (&f.hns_funding.txid(), 90)]),
        // A silent explorer raises nothing.
        FakeExplorer::silent(),
    ] {
        let c = hx::conn();
        hx::account(&c, &fx::seller_master());
        let t = sellers_open_trade(&c, &f);
        let w = LightWalletMock::watching(&[&lock_address(&f.terms)]);
        let node = sellers_node(&f, &[], w.clone());
        for now in [fx::START + 60, fx::START + 120] {
            let r = tick_seller(&c, &node, &e, now).await;
            assert!(r.events.is_empty());
        }
        assert!(w.rereads().is_empty());
        let st = hx::stored(&c, &t.trade_id);
        assert!(
            matches!(st.status, Some(Status::AwaitingReveal { .. })),
            "{:?}",
            st.status
        );
    }
}

/// The spend alarm's reread shares the thirty minutes with every other
/// reread for the exchange.
#[tokio::test(start_paused = true)]
async fn a_spend_alarm_waits_out_a_recent_reread() {
    let f = fx::trade();
    let c = hx::conn();
    hx::account(&c, &fx::seller_master());
    sellers_open_trade(&c, &f);
    let now = fx::START + 60;
    crate::db::queries::set_setting(
        &c,
        &light::last_reread_key(fx::NET),
        &(now - 600).to_string(),
    )
    .unwrap();
    let w = LightWalletMock::watching(&[&lock_address(&f.terms)]);
    let node = sellers_node(&f, &[], w.clone());
    let claim = claim_of(&f).txid();
    let e = FakeExplorer::listing(&[(&claim, 95), (&f.hns_funding.txid(), 90)]);
    tick_seller(&c, &node, &e, now).await;
    assert!(w.rereads().is_empty(), "a reread ten minutes ago");
    tick_seller(&c, &node, &e, now + 21 * 60).await;
    assert_eq!(w.rereads().len(), 1);
}

/// While the light node is not ready (it rereads, or is behind), the step
/// does not run, but an alarm that asked for a reread is still judged: a node
/// kept from the Buyer's claim shows the lock unconfirmed after the reread.
#[tokio::test(start_paused = true)]
async fn the_alarm_is_raised_while_the_node_is_not_ready_for_a_step() {
    let f = fx::trade();
    let c = hx::conn();
    hx::account(&c, &fx::seller_master());
    let t = sellers_open_trade(&c, &f);
    let w = LightWalletMock::watching(&[&lock_address(&f.terms)]);
    let claim = claim_of(&f).txid();
    let e = FakeExplorer::listing(&[(&claim, 95), (&f.hns_funding.txid(), 90)]);
    // A step sees the claim missing and asks for a reread.
    tick_seller(&c, &sellers_node(&f, &[], w.clone()), &e, fx::START + 60).await;
    assert_eq!(w.rereads().len(), 1);
    // Rolled back and cut off: the lock is no longer in a block here.
    let rolled_back = chain(true, &[(&f.hns_funding, -1)])
        .with_light_wallet(w.clone())
        .with_raw_transaction_err(crate::noncustodial::rpc::LIGHT_TX_UNSEEN);
    let point = Point::default();
    // The reread reset the node: its wallets are far behind the tip.
    *w.height.lock().unwrap() = Some(40);
    // Not back from the reread, and not yet the grace: nothing raised.
    let early = Ctx {
        node: Some(&rolled_back as &dyn crate::noncustodial::node_rpc::NodeRpc),
        ..hx::ctx(&c, Some(&point as &dyn MeetingPoint), fx::START + 120)
    };
    assert!(crate::exchange_io::job::alarm_pass(&early, Some(&e))
        .await
        .unwrap()
        .is_empty());
    // Ten minutes after the reread was asked, a node that did not come back
    // is no reason to stay quiet.
    let ctx = Ctx {
        node: Some(&rolled_back as &dyn crate::noncustodial::node_rpc::NodeRpc),
        ..hx::ctx(&c, Some(&point as &dyn MeetingPoint), fx::START + 60 + 600)
    };
    let events = crate::exchange_io::job::alarm_pass(&ctx, Some(&e))
        .await
        .unwrap();
    assert_eq!(
        events,
        vec![Event::SpendNotShown {
            trade_id: t.trade_id.clone(),
            claim_by: f.terms.btc_refund_time
        }]
    );
    assert_eq!(
        hx::stored(&c, &t.trade_id).status,
        Some(Status::NeedsAttention {
            reason: Attention::SpendNotShown,
            chain: Chain::Hns
        })
    );
    // Once: a second pass tells nothing new.
    assert!(crate::exchange_io::job::alarm_pass(&ctx, Some(&e))
        .await
        .unwrap()
        .is_empty());
    // The sync's own order while the node is not ready: a step without the
    // node (it writes "can't check the HNS chain"), then the alarm alone.
    // The Seller is not told again.
    let point2 = Point::default();
    let r = crate::exchange_io::job::tick_with(
        &hx::ctx(&c, Some(&point2 as &dyn MeetingPoint), fx::START + 700),
        Some(&e),
    )
    .await;
    assert!(r.events.is_empty());
    let again = Ctx {
        now: fx::START + 700,
        ..ctx
    };
    assert!(crate::exchange_io::job::alarm_pass(&again, Some(&e))
        .await
        .unwrap()
        .is_empty());
    // A step over the rolled-back node keeps the alarm too.
    tick_seller(&c, &rolled_back, &e, fx::START + 760).await;
    assert!(matches!(
        hx::stored(&c, &t.trade_id).status,
        Some(Status::NeedsAttention {
            reason: Attention::SpendNotShown,
            ..
        })
    ));
}

/// A spend the explorer has one block deep raises nothing: a node a block
/// behind is no node kept from the claim.
#[tokio::test(start_paused = true)]
async fn a_spend_one_block_deep_raises_nothing() {
    let f = fx::trade();
    let c = hx::conn();
    hx::account(&c, &fx::seller_master());
    sellers_open_trade(&c, &f);
    let w = LightWalletMock::watching(&[&lock_address(&f.terms)]);
    let node = sellers_node(&f, &[], w.clone());
    let claim = claim_of(&f).txid();
    let e = FakeExplorer::listing(&[(&claim, 100), (&f.hns_funding.txid(), 90)]);
    tick_seller(&c, &node, &e, fx::START + 60).await;
    assert!(w.rereads().is_empty());
}

/// The alarm is raised after its reread, not while the node rereads.
#[tokio::test(start_paused = true)]
async fn the_alarm_waits_for_its_reread() {
    let f = fx::trade();
    let c = hx::conn();
    hx::account(&c, &fx::seller_master());
    let t = sellers_open_trade(&c, &f);
    let w = LightWalletMock::watching(&[&lock_address(&f.terms)]);
    let claim = claim_of(&f).txid();
    let e = FakeExplorer::listing(&[(&claim, 95), (&f.hns_funding.txid(), 90)]);
    tick_seller(&c, &sellers_node(&f, &[], w.clone()), &e, fx::START + 60).await;
    // Rereading: the node's wallets are behind its tip.
    let rereading = sellers_node(&f, &[], w.clone());
    *w.height.lock().unwrap() = Some(40);
    let r = tick_seller(&c, &rereading, &e, fx::START + 120).await;
    assert!(r.events.is_empty());
    assert!(matches!(
        hx::stored(&c, &t.trade_id).status,
        Some(Status::AwaitingReveal { .. })
    ));
}
