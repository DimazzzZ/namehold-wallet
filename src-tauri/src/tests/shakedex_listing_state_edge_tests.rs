//! R22 and R28 edges of the after-lock job that `shakedex_listing_state_tests`
//! leaves out: a purchase whose TRANSFER is spent in the mempool, a FINALIZE
//! home hsd cannot show mined, and a reorg between two reads of the same
//! purchase in one sync. Same fixture and mock node as there.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde_json::{json, Value};

use crate::db::queries::ListingState;
use crate::noncustodial::sync::COV_FINALIZE;
use crate::tests::mock_node_rpc::RpcCall;
use crate::tests::shakedex_listing_state_tests::{
    cancel_mined_at, coin, fx, height_item, home_rest, info, listing, name_hash, node, paid,
    purchase_rest, run, transfer_out_of_lock, txid, Fx, NAME, NAME_HEIGHT, TIP,
};

/// R22: the lock coin bought, the name's owner the purchase's TRANSFER, and
/// hsd's 404 for that TRANSFER (the buyer's FINALIZE spends it in the
/// mempool, `fullnode.js` `getCoin`). The owner coin tells nothing, so the
/// purchase is found from our coin of it at the payment address and read
/// with `GET /tx`: Sold with its txid, the lock outpoint kept.
#[tokio::test]
async fn a_purchase_whose_transfer_is_spent_in_the_mempool_is_found_from_our_coin() {
    let f = fx(ListingState::Listed);
    let buy = txid("b1");
    paid(&f, &buy, 2, TIP, false);
    let rpc = node(
        info((&buy, 0)),
        vec![],
        purchase_rest(&f, &buy, TIP, &f.payment),
    );
    run(&f, &rpc).await;
    let l = listing(&f);
    assert_eq!(l.state, ListingState::Sold);
    assert_eq!(l.sold_txid.as_deref(), Some(buy.as_str()));
    assert_eq!(
        (l.lock_txid.as_deref(), l.lock_vout),
        (Some(f.lock_txid.as_str()), Some(0))
    );
    assert!(rpc.calls().contains(&RpcCall::TxByHash(buy.clone())));
}

/// The FINALIZE home `d1…:0` of our mined cancel `c1…:0`, as hsd's `GET
/// /coin` sends it, at `height` (-1: in the mempool).
fn home_coin(f: &Fx, height: i64) -> crate::noncustodial::rpc::NodeCoin {
    coin(
        &txid("d1"),
        0,
        &f.cancel,
        COV_FINALIZE,
        vec![name_hash(), height_item(NAME_HEIGHT)],
        height,
    )
}

/// R28: the cancel's TRANSFER and the lock coin both hsd's 404 and the
/// name's owner a FINALIZE at our cancel address, mined, whose transaction
/// hsd finds neither by hash nor in the block at the owner coin's height
/// (no index, and a reorg moved it): nothing proves the name home, so the
/// listing still awaits its FINALIZE, its cancel kept.
#[tokio::test]
async fn a_finalize_home_hsd_cannot_find_leaves_the_cancel_awaiting() {
    let f = fx(ListingState::Listed);
    let c = cancel_mined_at(&f);
    let d1 = txid("d1");
    let rpc = node(info((&d1, 0)), vec![home_coin(&f, TIP)], Value::Null)
        .with_block_hash("ab".repeat(32))
        .with_block(json!({ "height": TIP, "tx": [] }));
    run(&f, &rpc).await;
    let l = listing(&f);
    assert_eq!(l.state, ListingState::CancelAwaitingFinalize);
    assert_eq!(
        (l.cancel_txid.as_deref(), l.cancel_vout),
        (Some(c.0.as_str()), Some(0))
    );
    assert!(rpc.calls().contains(&RpcCall::TxByHash(d1)));
    assert!(rpc.calls().contains(&RpcCall::BlockHash(TIP)));

    // The same chain with the index: Cancelled, so the search above was the
    // one that decided.
    let f = fx(ListingState::Listed);
    let c = cancel_mined_at(&f);
    let rpc = node(
        info((&txid("d1"), 0)),
        vec![home_coin(&f, TIP)],
        home_rest(&txid("d1"), (&c.0, 0), &f.cancel, TIP),
    );
    run(&f, &rpc).await;
    assert_eq!(listing(&f).state, ListingState::Cancelled, "found");
}

/// R28: hsd names a coin the owner only once its block is connected, so an
/// owner coin `GET /coin` shows in the mempool (a reorg between the name
/// read and the coin read put the FINALIZE home back there) is no FINALIZE
/// home and no cancel: the listing still awaits its FINALIZE, and that
/// transaction is not even read.
#[tokio::test]
async fn an_owner_coin_back_in_the_mempool_leaves_the_cancel_awaiting() {
    let f = fx(ListingState::Listed);
    cancel_mined_at(&f);
    let d1 = txid("d1");
    let rpc = node(
        info((&d1, 0)),
        vec![home_coin(&f, -1)],
        home_rest(&d1, (&txid("c1"), 0), &f.cancel, TIP),
    );
    run(&f, &rpc).await;
    assert_eq!(listing(&f).state, ListingState::CancelAwaitingFinalize);
    assert!(!rpc.calls().contains(&RpcCall::TxByHash(d1)));
}

/// Our FINALIZE into the lock `f1…:0` as hsd's `GET /tx` sends it: input 0
/// spends the lock TRANSFER `e1…:0`, output 0 is the FINALIZE of NAME at
/// our lock (hsd's seven items).
fn lock_finalize_rest(f: &Fx) -> Value {
    json!({
        "hash": f.lock_txid, "height": TIP - 20, "hex": "00",
        "inputs": [ { "prevout": { "hash": f.transfer_txid, "index": 0 } } ],
        "outputs": [
            { "value": 1_000_000, "address": f.lock, "covenant": { "type": COV_FINALIZE,
              "action": "FINALIZE",
              "items": [name_hash(), height_item(NAME_HEIGHT), hex::encode(NAME), "00",
                        "00000000", "00000000", "bb".repeat(32)] } }
        ]
    })
}

/// R19 + R22, a reorg inside one sync: a listing back at ReadyToFinalize
/// without its outpoint (its FINALIZE dropped), whose FINALIZE was mined
/// after all and its lock coin bought. The purchase is a mined lead and hsd
/// shows the coin it spends as this listing's FINALIZE; but when the
/// listing is judged again with that outpoint, hsd shows the purchase back
/// in the mempool. No verdict either way: neither Sold nor Aborted, the
/// listing left as it was. Without the reorg the same chain is Sold.
#[tokio::test]
async fn a_proven_lock_whose_purchase_a_reorg_unmines_is_left_as_it_is() {
    for reorg in [true, false] {
        let f = fx(ListingState::ReadyToFinalize);
        f.conn
            .execute(
                "UPDATE shakedex_listings SET lock_txid = NULL, lock_vout = NULL,
                     lock_finalize_draft_id = NULL, steps_json = '[]',
                     listing_file_json = NULL, expires_at = NULL",
                [],
            )
            .unwrap();
        let buy = txid("b1");
        paid(&f, &buy, 2, TIP, false);
        let mined = purchase_rest(&f, &buy, TIP, &f.payment);
        let unmined = purchase_rest(&f, &buy, -1, &f.payment);
        let finalize = lock_finalize_rest(&f);
        let (fin, b) = (f.lock_txid.clone(), buy.clone());
        let finalize_read = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&finalize_read);
        let rpc = node(
            info((&buy, 0)),
            vec![transfer_out_of_lock(&f, &buy, &f.buyer, TIP)],
            Value::Null,
        )
        .with_tx_by_hash_fn(move |t| {
            Ok(if t == fin {
                seen.store(true, Ordering::SeqCst);
                finalize.clone()
            } else if t == b && reorg && seen.load(Ordering::SeqCst) {
                unmined.clone()
            } else if t == b {
                mined.clone()
            } else {
                Value::Null
            })
        });
        run(&f, &rpc).await;
        assert!(finalize_read.load(Ordering::SeqCst), "reorg {reorg}");
        let l = listing(&f);
        if reorg {
            assert_eq!(l.state, ListingState::ReadyToFinalize);
            assert_eq!(l.sold_txid, None);
            assert_eq!(l.lock_txid, None);
        } else {
            assert_eq!(l.state, ListingState::Sold);
            assert_eq!(l.sold_txid.as_deref(), Some(buy.as_str()));
            assert_eq!(l.lock_txid.as_deref(), Some(f.lock_txid.as_str()));
        }
    }
}
