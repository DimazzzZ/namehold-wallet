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
    assert!(NEEDS_LIGHT_SETTING.contains("Exchange in light mode"));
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
    use crate::exchange_io::env::{NEEDS_LIGHT_BUYER_EXPLORER, NEEDS_NODE, NEEDS_SENDING_NODE};
    let all = [
        NEEDS_LIGHT_SETTING,
        NEEDS_LIGHT_FIRST_SYNC,
        NEEDS_LIGHT_WALLET_BEHIND,
        NEEDS_LIGHT_NODE_SYNCED,
        NEEDS_LIGHT_BUYER_EXPLORER,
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

#[tokio::test]
async fn a_buyer_in_light_mode_does_not_commit_until_the_explorer_can_agree() {
    let light_node = MockNodeRpc::new().with_light_wallet(LightWalletMock::watching(&[]));
    assert_eq!(
        light::ready_to_commit(&light_node, Role::Buyer),
        Some(crate::exchange_io::env::NEEDS_LIGHT_BUYER_EXPLORER)
    );
    assert_eq!(light::ready_to_commit(&light_node, Role::Seller), None);
    let full = MockNodeRpc::new();
    assert_eq!(light::ready_to_commit(&full, Role::Buyer), None);
    assert!(full.calls().is_empty());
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

/// A light-mode Buyer's trade cannot be finished in this version: a maker in
/// light mode declines a take that makes it the Buyer.
#[tokio::test(start_paused = true)]
async fn a_maker_in_light_mode_declines_a_take_that_makes_it_the_buyer() {
    let o = hx::offer(Side::Buy);
    let c = hx::conn();
    hx::account(&c, &fx::buyer_master());
    store::insert_offer(&c, P, &o, fx::START).unwrap();
    let s = crate::noncustodial::exchange::keys::trade_keys(&fx::seller_master(), fx::NET, 0, 0)
        .unwrap();
    let take = hx::envelope(
        &relay_msg::new_relay_key(),
        &relay_msg::relay_pubkey_hex(&o.relay_key),
        &o.id,
        &hx::trade_id(0x31),
        Body::Take(TakeRequest {
            hns_amount: 2_000 * HNS,
            hns_pubkey: hex::encode(s.hns_pubkey),
            btc_pubkey: hex::encode(s.btc_pubkey),
            hash: None,
            start: fx::START,
        }),
    );
    let wallet = LightWalletMock::watching(&[]);
    let node = MockNodeRpc::new().with_light_wallet(wallet.clone());
    let point = tick_with(&c, &node, vec![take], fx::START + 10).await;
    assert!(store::trade(&c, P, &hx::trade_id(0x31)).unwrap().is_none());
    match &point.sent_bodies()[..] {
        [Body::Decline { reason }] => assert!(reason.contains("light mode"), "{reason}"),
        other => panic!("{other:?}"),
    }
    assert!(wallet.watched().is_empty());
}

#[test]
fn a_light_mode_refusal_replaces_an_available_exchange_only() {
    use crate::commands::exchange::with_light_readiness;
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
    };
    let r = with_light_readiness(o(true, None), Some(NEEDS_LIGHT_NODE_SYNCED));
    assert!(!r.available);
    assert_eq!(r.refusal.as_deref(), Some(NEEDS_LIGHT_NODE_SYNCED));
    // The node rule's own refusal stays the one shown.
    let r = with_light_readiness(
        o(false, Some(NEEDS_LIGHT_SETTING)),
        Some(NEEDS_LIGHT_NODE_SYNCED),
    );
    assert_eq!(r.refusal.as_deref(), Some(NEEDS_LIGHT_SETTING));
    assert!(with_light_readiness(o(true, None), None).available);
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
