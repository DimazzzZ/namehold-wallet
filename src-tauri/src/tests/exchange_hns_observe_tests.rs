//! `hns_observe` over a node's `GET /tx/address` entries (hsd's shape: the
//! transaction's `hex` and its `height`, -1 in the mempool), and the HNS
//! and Bitcoin sends of `runner`: what the node already has, what it does
//! not take, and sources that refuse.

use std::collections::HashMap;

use serde_json::json;

use super::exchange_fixture as fx;
use super::exchange_job_harness::BlindBtc;
use super::mock_node_rpc::{node_status_with_indexes, MockNodeRpc, RpcCall};
use crate::exchange_io::btc_source::BtcSource;
use crate::exchange_io::hns_observe::{node_tx, observe, seen_from, NodeTx, NEEDS_INDEXED_NODE};
use crate::exchange_io::runner::{self, HnsIo};
use crate::noncustodial::exchange::engine::{Holdings, SpendKind, Status};
use crate::noncustodial::rpc::BlockchainInfo;
use crate::noncustodial::tx::{Outpoint, Transaction};

const NOW: u64 = fx::START + 60;

fn info(mtp: Option<u64>) -> BlockchainInfo {
    BlockchainInfo {
        blocks: 100,
        chain: Some("regtest".into()),
        mediantime: mtp,
        ..Default::default()
    }
}

/// An indexed regtest node at tip 100 and `mtp`, with `txs` at the lock's
/// address.
fn node(mtp: u64, txs: &[(&Transaction, i64)]) -> MockNodeRpc {
    MockNodeRpc::new()
        .with_node_status(node_status_with_indexes(true, true))
        .with_blockchain_info(info(Some(mtp)))
        .with_txs_by_address(
            txs.iter()
                .map(|(t, h)| json!({ "hex": t.to_hex(), "height": h }))
                .collect(),
        )
}

fn claim(f: &fx::Trade) -> Transaction {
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

fn refund(f: &fx::Trade) -> Transaction {
    let hex_tx = f.seller().hns_refund_hex.unwrap();
    Transaction::decode(&hex::decode(hex_tx).unwrap()).unwrap()
}

#[test]
fn a_node_entry_without_its_bytes_or_its_height_is_an_error() {
    let f = fx::trade();
    let hex_tx = f.hns_funding.to_hex();
    let e = |v: serde_json::Value| node_tx(&v).err().unwrap().to_string();
    assert!(e(json!({ "height": 3 })).contains("has no hex"));
    assert!(e(json!({ "hex": "zz", "height": 3 })).contains("hex is malformed"));
    assert!(e(json!({ "hex": hex_tx })).contains("has no height"));
    assert!(e(json!({ "hex": hex_tx, "height": "3" })).contains("has no height"));
    let mempool = node_tx(&json!({ "hex": hex_tx, "height": -1 })).unwrap();
    assert_eq!(mempool.height, None);
    assert_eq!(mempool.tx.txid(), f.hns_funding.txid());
    let mined = node_tx(&json!({ "hex": hex_tx, "height": 7 })).unwrap();
    assert_eq!(mined.height, Some(7));
}

/// A node ahead of the tip it reported (a block between two reads) gives
/// its transaction no confirmation yet.
#[test]
fn a_lock_above_the_tip_has_no_confirmation() {
    let f = fx::trade();
    let txs = [NodeTx {
        tx: f.hns_funding.clone(),
        height: Some(12),
    }];
    let v = seen_from(&f.terms, &txs, 11, 0, None, false).unwrap();
    assert_eq!(v.lock.unwrap().confirmations, 0);
    let v = seen_from(&f.terms, &txs, 12, 0, None, false).unwrap();
    assert_eq!(v.lock.unwrap().confirmations, 1);
}

/// Two spends of the lock (the Seller's refund mined, the Buyer's claim
/// still in the mempool, as after a race): the mined one is the spend, in
/// whichever order the node lists them.
#[test]
fn a_mined_spend_wins_over_one_in_the_mempool() {
    let f = fx::trade();
    let funding = NodeTx {
        tx: f.hns_funding.clone(),
        height: Some(10),
    };
    let mined = || NodeTx {
        tx: refund(&f),
        height: Some(11),
    };
    let pending = || NodeTx {
        tx: claim(&f),
        height: None,
    };
    let own = f.hns_lock();
    for txs in [
        vec![
            NodeTx {
                tx: funding.tx.clone(),
                height: funding.height,
            },
            pending(),
            mined(),
        ],
        vec![
            NodeTx {
                tx: funding.tx.clone(),
                height: funding.height,
            },
            mined(),
            pending(),
        ],
    ] {
        let v = seen_from(&f.terms, &txs, 20, 0, Some(&own), true).unwrap();
        let s = v.lock.unwrap().spend.unwrap();
        assert_eq!(s.txid, refund(&f).txid());
        assert_eq!(s.confirmations, 10);
        assert_eq!(s.secret, None);
        assert_eq!(v.revealed, Some(f.secret()), "the claim still shows it");
    }
}

#[tokio::test]
async fn a_node_without_the_indexes_or_its_median_time_is_refused() {
    let f = fx::trade();
    for (tx, address) in [(false, true), (true, false)] {
        let n = MockNodeRpc::new()
            .with_node_status(node_status_with_indexes(tx, address))
            .with_blockchain_info(info(Some(NOW)))
            .with_txs_by_address(Vec::new());
        let e = observe(&n, &f.terms, None, false).await.unwrap_err();
        assert!(e.to_string().contains(NEEDS_INDEXED_NODE), "{e}");
        assert!(
            n.calls_matching(|c| matches!(c, RpcCall::TxsByAddress(_)))
                .is_empty(),
            "an unindexed node's empty list is never read"
        );
    }
    let n = MockNodeRpc::new()
        .with_node_status(node_status_with_indexes(true, true))
        .with_blockchain_info(info(None))
        .with_txs_by_address(Vec::new());
    let e = observe(&n, &f.terms, None, false).await.unwrap_err();
    assert!(e.to_string().contains("median time"), "{e}");

    let n = node(NOW, &[(&f.hns_funding, 10)]);
    let v = observe(&n, &f.terms, Some(&f.hns_lock()), true)
        .await
        .unwrap();
    assert_eq!(v.mtp, NOW);
    assert_eq!(v.lock.unwrap().confirmations, 91);
}

// ------------------------------------------------------------------ sends

fn io<'a>(n: &'a MockNodeRpc, settings: &'a HashMap<String, String>) -> HnsIo<'a> {
    HnsIo {
        node: n,
        settings,
        network: fx::NET,
    }
}

fn sends(n: &MockNodeRpc) -> usize {
    n.calls_matching(|c| matches!(c, RpcCall::SendRawTransaction { .. }))
        .len()
}

#[tokio::test]
async fn a_transaction_the_node_already_has_is_not_sent_again() {
    let f = fx::trade();
    let n = node(NOW, &[]).with_raw_transaction(json!({ "txid": f.hns_funding.txid() }));
    let s = HashMap::new();
    assert!(runner::send_hns(&io(&n, &s), &f.hns_funding.to_hex())
        .await
        .unwrap());
    assert_eq!(sends(&n), 0);
    let e = runner::send_hns(&io(&n, &s), "not hex").await.unwrap_err();
    assert!(e.to_string().contains("tx is not hex"), "{e}");
}

#[tokio::test]
async fn a_bitcoin_send_needs_one_source_to_take_it() {
    let f = fx::trade();
    let hex_tx = crate::noncustodial::exchange::btc_htlc::encode_tx(&f.buyer.funding);
    let e = runner::send_btc(&[], &hex_tx).await.unwrap_err();
    assert!(e.to_string().contains("no Bitcoin source"), "{e}");

    let refusing = || BlindBtc {
        refuse_sends: true,
        ..Default::default()
    };
    let only_refusing: Vec<Box<dyn BtcSource>> = vec![Box::new(refusing())];
    let e = runner::send_btc(&only_refusing, &hex_tx).await.unwrap_err();
    assert!(e.to_string().contains("refused the transaction"), "{e}");

    let taking = BlindBtc::default();
    let took = taking.sent.clone();
    let one_takes: Vec<Box<dyn BtcSource>> = vec![Box::new(refusing()), Box::new(taking)];
    runner::send_btc(&one_takes, &hex_tx).await.unwrap();
    assert_eq!(*took.lock().unwrap(), vec![hex_tx]);
}

fn blind() -> Vec<Box<dyn BtcSource>> {
    vec![Box::new(BlindBtc {
        mtp: NOW,
        ..Default::default()
    })]
}

/// The Buyer's reveal: recorded before the send, so a claim the node does
/// not take still counts as revealed.
#[tokio::test]
async fn the_buyers_claim_is_recorded_as_revealed_before_it_is_sent() {
    let f = fx::trade();
    let s = HashMap::new();
    let p = fx::policy();

    let taken = node(NOW, &[(&f.hns_funding, 10)])
        .with_raw_transaction(json!({ "txid": claim(&f).txid() }));
    let mut h = f.buyer();
    let rep = runner::run_step(Some(&io(&taken, &s)), &blind(), &mut h, NOW, &p).await;
    assert_eq!(rep.sent, vec![SpendKind::HnsClaim], "{:?}", rep.errors);
    assert_eq!(h.sent.hns_claim_at, Some(NOW));
    assert_eq!(rep.step.unwrap().status, Status::Revealing);

    let not_taken = node(NOW, &[(&f.hns_funding, 10)])
        .with_raw_transaction_not_found()
        .with_send_raw_transaction(claim(&f).txid());
    let mut h = f.buyer();
    let rep = runner::run_step(Some(&io(&not_taken, &s)), &blind(), &mut h, NOW, &p).await;
    assert!(rep.sent.is_empty());
    assert_eq!(
        rep.errors,
        vec!["HNS: the node did not take the HnsClaim".to_owned()]
    );
    assert_eq!(h.sent.hns_claim_at, Some(NOW), "the secret may be out");
    assert_eq!(sends(&not_taken), 1);
}

async fn seller_step(n: &MockNodeRpc, h: &mut Holdings, now: u64) -> runner::StepReport {
    let s = HashMap::new();
    runner::run_step(Some(&io(n, &s)), &blind(), h, now, &fx::policy()).await
}

/// The Seller's funding not seen yet goes out again; it records no time.
#[tokio::test]
async fn the_sellers_unseen_funding_is_sent_again() {
    let f = fx::trade();
    let n = node(NOW, &[]).with_raw_transaction(json!({ "txid": f.hns_funding.txid() }));
    let mut h = f.seller();
    let before = h.sent.clone();
    let rep = seller_step(&n, &mut h, NOW).await;
    assert_eq!(rep.sent, vec![SpendKind::HnsFunding], "{:?}", rep.errors);
    assert_eq!(h.sent, before);
}

/// The Seller's lock unclaimed past its refund time: the refund goes out
/// and is recorded.
#[tokio::test]
async fn the_sellers_refund_is_sent_once_its_time_is_open() {
    let f = fx::trade();
    let late = f.terms.hns_refund_time + 3600;
    let n = node(late, &[(&f.hns_funding, 10)])
        .with_raw_transaction(json!({ "txid": refund(&f).txid() }));
    let mut h = f.seller();
    let rep = seller_step(&n, &mut h, late).await;
    assert_eq!(rep.sent, vec![SpendKind::HnsRefund], "{:?}", rep.errors);
    assert_eq!(h.sent.hns_refund_at, Some(late));
}
