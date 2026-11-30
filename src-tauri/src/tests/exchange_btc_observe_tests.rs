//! `btc_observe::observe` over an in-memory Bitcoin chain with real blocks
//! (`exchange_fake_btc::FakeBtc`): the lock's confirmations only as far as
//! they are proven, every source naming the same block, and its spend
//! classified from the spender's own witness. A twisted source stands for
//! one that lies.

use std::sync::Mutex;

use async_trait::async_trait;
use bitcoin::block::Header;
use bitcoin::hashes::Hash;
use bitcoin::{
    Address, Amount, BlockHash, OutPoint, ScriptBuf, Sequence, Transaction as BtcTx, TxIn,
    TxMerkleNode, TxOut, Txid, Witness,
};

use super::exchange_fake_btc::FakeBtc;
use super::exchange_fixture as fx;
use super::exchange_job_harness as hx;
use crate::error::AppError;
use crate::exchange_io::btc_observe::observe;
use crate::exchange_io::btc_source::{BtcSource, Outspend, SourceUtxo};
use crate::exchange_io::job::{tick, uncommitted, Ctx, Event};
use crate::exchange_io::runner::{self, HnsIo};
use crate::noncustodial::exchange::btc_account::BtcCoin;
use crate::noncustodial::exchange::btc_htlc;
use crate::noncustodial::exchange::commit::{self, BuyerCommit, SellerCommit};
use crate::noncustodial::exchange::engine::{Role, SpendKind, Status};
use crate::noncustodial::exchange::relay_msg::{self, Side};
use crate::noncustodial::exchange::terms::Terms;

/// A trade whose Buyer funded its BTC lock from a coin of `chain`.
struct OnChain {
    chain: FakeBtc,
    terms: Terms,
    buyer: BuyerCommit,
    seller: SellerCommit,
}

impl OnChain {
    /// The chain's clock starts at `time`; the trade's at `fx::START`.
    fn new(time: u32) -> OnChain {
        let chain = FakeBtc::new(time);
        let bm = fx::buyer_master();
        let sm = fx::seller_master();
        let value = 1_000_000;
        let op = chain.fund(&fx::btc_address(&bm, 0, 0), value);
        let coin = BtcCoin {
            txid: op.txid.to_string(),
            vout: op.vout,
            value,
            branch: 0,
            index: 0,
            height: Some(11),
        };
        let terms = fx::terms_at(fx::START);
        let p = fx::policy();
        let buyer = commit::buyer_commit(&commit::BuyerCommitInput {
            master: &bm,
            account: 0,
            trade_index: 0,
            secret_nonce: &fx::NONCE,
            terms: &terms,
            policy: &p,
            btc_coins: std::slice::from_ref(&coin),
            btc_change_to: &fx::btc_address(&bm, 1, 0),
            btc_refund_to: &fx::btc_address(&bm, 0, 1),
            btc_rate: 2,
            hns_rate: 1,
            hns_to: &fx::hns_address(&bm, 0),
        })
        .unwrap();
        let seller = commit::seller_commit(&commit::SellerCommitInput {
            master: &sm,
            account: 0,
            trade_index: 0,
            terms: &terms,
            policy: &p,
            hns_funding: &fx::hns_funding(&terms),
            btc_lock: &buyer.btc_lock,
            hns_rate: 1,
            hns_refund_to: &fx::hns_address(&sm, 2),
            btc_rate: 2,
            btc_claim_to: &fx::btc_address(&sm, 0, 0),
        })
        .unwrap();
        OnChain {
            chain,
            terms,
            buyer,
            seller,
        }
    }

    async fn lock(&self) {
        self.chain
            .broadcast(&btc_htlc::encode_tx(&self.buyer.funding))
            .await
            .unwrap();
    }

    fn sources(&self) -> Vec<Box<dyn BtcSource>> {
        vec![Box::new(self.chain.clone())]
    }

    fn lock_txid(&self) -> Txid {
        self.buyer.funding.compute_txid()
    }

    fn outpoint(&self) -> OutPoint {
        OutPoint {
            txid: self.lock_txid(),
            vout: self.buyer.btc_lock.vout,
        }
    }

    /// The Seller's claim of the BTC lock with the secret.
    fn claim(&self) -> BtcTx {
        btc_htlc::finish_claim(
            &self.seller.btc_claims[0],
            &self.terms.btc_params().unwrap(),
            &self.buyer.holdings.secret.unwrap(),
        )
        .unwrap()
    }
}

#[tokio::test]
async fn a_mined_lock_counts_only_the_confirmations_proven_up_to_the_terms() {
    let t = OnChain::new(fx::START as u32);
    t.lock().await;
    let mut h = t.buyer.holdings.clone();
    let v = observe(&t.sources(), &h).await.unwrap();
    let l = v.lock.unwrap();
    assert_eq!(l.confirmations, 0, "in the mempool");
    assert!(l.matches);
    assert_eq!(l.spend, None);

    t.chain.mine(1);
    h.terms.btc_confirmations = 3;
    let l = observe(&t.sources(), &h).await.unwrap().lock.unwrap();
    assert_eq!(l.confirmations, 1);
    t.chain.mine(5);
    let l = observe(&t.sources(), &h).await.unwrap().lock.unwrap();
    assert_eq!(l.confirmations, 3, "proven up to what the terms need");
    assert_eq!(l.outpoint, t.buyer.btc_lock);
}

#[tokio::test]
async fn no_recorded_lock_or_none_any_source_knows_is_no_lock() {
    let t = OnChain::new(fx::START as u32);
    let mut h = t.seller.holdings.clone();
    // Not broadcast: no source has the lock transaction.
    let v = observe(&t.sources(), &h).await.unwrap();
    assert!(v.lock.is_none());
    h.btc_lock = None;
    let v = observe(&t.sources(), &h).await.unwrap();
    assert!(v.lock.is_none());
    assert!(v.mtp > 0);
}

#[tokio::test]
async fn sources_that_disagree_on_the_block_prove_no_confirmation() {
    let t = OnChain::new(fx::START as u32);
    t.lock().await;
    t.chain.mine(2);
    let h = t.buyer.holdings.clone();
    let agree: Vec<Box<dyn BtcSource>> = vec![Box::new(t.chain.clone()), Box::new(t.chain.clone())];
    let l = observe(&agree, &h).await.unwrap().lock.unwrap();
    assert_eq!(l.confirmations, 1);
    // The second source never saw the lock mined.
    let blind: Vec<Box<dyn BtcSource>> = vec![
        Box::new(t.chain.clone()),
        Box::new(FakeBtc::new(fx::START as u32)),
    ];
    let l = observe(&blind, &h).await.unwrap().lock.unwrap();
    assert_eq!(l.confirmations, 0);
}

/// A source over a real chain that lies in one way.
struct Twisted {
    inner: FakeBtc,
    /// `raw_tx` answers these, whatever their real txid.
    raw: Vec<(Txid, BtcTx)>,
    /// `outspend` of every outpoint names this spender.
    spender: Option<Txid>,
    /// `tx_block` names a block that is not the one its proof is for.
    other_block: bool,
    /// `merkle` gives no branch: the proof does not reach the root.
    no_branch: bool,
    real_block: Mutex<Option<BlockHash>>,
}

impl Twisted {
    fn new(inner: &FakeBtc) -> Twisted {
        Twisted {
            inner: inner.clone(),
            raw: Vec::new(),
            spender: None,
            other_block: false,
            no_branch: false,
            real_block: Mutex::new(None),
        }
    }

    fn real(&self, hash: &BlockHash) -> BlockHash {
        match *self.real_block.lock().unwrap() {
            Some(real) if self.other_block && *hash == BlockHash::all_zeros() => real,
            _ => *hash,
        }
    }
}

#[async_trait]
impl BtcSource for Twisted {
    fn label(&self) -> String {
        "twisted".into()
    }
    async fn tip(&self) -> Result<(u64, u64), AppError> {
        self.inner.tip().await
    }
    async fn raw_tx(&self, txid: &Txid) -> Result<Option<BtcTx>, AppError> {
        if let Some((_, tx)) = self.raw.iter().find(|(id, _)| id == txid) {
            return Ok(Some(tx.clone()));
        }
        self.inner.raw_tx(txid).await
    }
    async fn tx_block(&self, txid: &Txid) -> Result<Option<(u64, BlockHash)>, AppError> {
        let got = self.inner.tx_block(txid).await?;
        if !self.other_block {
            return Ok(got);
        }
        Ok(got.map(|(h, real)| {
            *self.real_block.lock().unwrap() = Some(real);
            (h, BlockHash::all_zeros())
        }))
    }
    async fn merkle(
        &self,
        txid: &Txid,
        block: &BlockHash,
    ) -> Result<(Vec<TxMerkleNode>, u32), AppError> {
        let (branch, pos) = self.inner.merkle(txid, &self.real(block)).await?;
        Ok((if self.no_branch { Vec::new() } else { branch }, pos))
    }
    async fn header_at(&self, height: u64) -> Result<Header, AppError> {
        self.inner.header_at(height).await
    }
    async fn header(&self, hash: &BlockHash) -> Result<Header, AppError> {
        self.inner.header(&self.real(hash)).await
    }
    async fn outspend(&self, o: &OutPoint) -> Result<Option<Outspend>, AppError> {
        match self.spender {
            Some(id) => Ok(Some(Outspend::Spent { txid: Some(id) })),
            None => self.inner.outspend(o).await,
        }
    }
    async fn utxos(&self, address: &Address) -> Result<Vec<SourceUtxo>, AppError> {
        self.inner.utxos(address).await
    }
    async fn fee_rate(&self) -> Result<u64, AppError> {
        self.inner.fee_rate().await
    }
    async fn broadcast(&self, tx_hex: &str) -> Result<Txid, AppError> {
        self.inner.broadcast(tx_hex).await
    }
}

#[tokio::test]
async fn a_source_that_answers_with_another_transaction_is_refused() {
    let t = OnChain::new(fx::START as u32);
    t.lock().await;
    let mut s = Twisted::new(&t.chain);
    s.raw = vec![(t.lock_txid(), t.claim())];
    let e = observe(&[Box::new(s) as Box<dyn BtcSource>], &t.buyer.holdings)
        .await
        .unwrap_err();
    assert!(
        e.to_string().contains("returned another transaction"),
        "{e}"
    );
}

#[tokio::test]
async fn a_proof_for_another_block_than_the_one_named_is_refused() {
    let t = OnChain::new(fx::START as u32);
    t.lock().await;
    t.chain.mine(1);
    let mut s = Twisted::new(&t.chain);
    s.other_block = true;
    let e = observe(&[Box::new(s) as Box<dyn BtcSource>], &t.buyer.holdings)
        .await
        .unwrap_err();
    assert!(e.to_string().contains("proof is for something else"), "{e}");

    let mut s = Twisted::new(&t.chain);
    s.no_branch = true;
    let e = observe(&[Box::new(s) as Box<dyn BtcSource>], &t.buyer.holdings)
        .await
        .unwrap_err();
    assert!(e.to_string().contains("Merkle branch"), "{e}");
}

#[tokio::test]
async fn the_sellers_claim_is_seen_with_its_secret_and_its_confirmations() {
    let t = OnChain::new(fx::START as u32);
    t.lock().await;
    t.chain.mine(1);
    let claim = t.claim();
    t.chain
        .broadcast(&btc_htlc::encode_tx(&claim))
        .await
        .unwrap();
    for (who, h) in [
        ("buyer", t.buyer.holdings.clone()),
        ("seller", t.seller.holdings.clone()),
    ] {
        let s = observe(&t.sources(), &h).await.unwrap().lock.unwrap().spend;
        let s = s.unwrap_or_else(|| panic!("{who}: the claim is not seen"));
        assert_eq!(s.txid, claim.compute_txid().to_string(), "{who}");
        assert_eq!(s.secret, t.buyer.holdings.secret, "{who}");
        assert_eq!(s.confirmations, 0, "{who}: in the mempool");
    }
    // Two sources naming the same spender: it is read once.
    let two: Vec<Box<dyn BtcSource>> = vec![Box::new(t.chain.clone()), Box::new(t.chain.clone())];
    let s = observe(&two, &t.buyer.holdings)
        .await
        .unwrap()
        .lock
        .unwrap();
    assert_eq!(s.spend.unwrap().txid, claim.compute_txid().to_string());
    t.chain.mine(1);
    let s = observe(&t.sources(), &t.seller.holdings)
        .await
        .unwrap()
        .lock
        .unwrap()
        .spend
        .unwrap();
    assert_eq!(s.confirmations, 1);
}

/// The Buyer's refund, once its time has come: no secret, and the Buyer's
/// step sends it and records when.
#[tokio::test]
async fn the_buyers_refund_is_sent_when_open_and_seen_without_a_secret() {
    let refund_open = fx::terms_at(fx::START).btc_refund_time + 7200;
    let t = OnChain::new(refund_open as u32);
    t.lock().await;
    t.chain.mine(1);
    let node = super::mock_node_rpc::MockNodeRpc::new()
        .with_node_status(super::mock_node_rpc::node_status_with_indexes(true, true))
        .with_blockchain_info(crate::noncustodial::rpc::BlockchainInfo {
            blocks: 100,
            chain: Some("regtest".into()),
            mediantime: Some(refund_open),
            ..Default::default()
        })
        .with_txs_by_address(Vec::new());
    let settings = std::collections::HashMap::new();
    let io = HnsIo {
        node: &node,
        settings: &settings,
        network: fx::NET,
    };
    let mut h = t.buyer.holdings.clone();
    let rep = runner::run_step(Some(&io), &t.sources(), &mut h, refund_open, &fx::policy()).await;
    assert_eq!(rep.sent, vec![SpendKind::BtcRefund], "{:?}", rep.errors);
    assert_eq!(h.sent.btc_refund_first_at, Some(refund_open));
    assert!(!rep.read_failed);

    t.chain.mine(1);
    let s = observe(&t.sources(), &h)
        .await
        .unwrap()
        .lock
        .unwrap()
        .spend
        .unwrap();
    assert_eq!(s.secret, None);
    assert_eq!(s.confirmations, 1);
    let refund = btc_htlc::decode(&h.btc_refunds[0].tx_hex).unwrap();
    assert_eq!(s.txid, refund.compute_txid().to_string());
}

/// A spender a source names is believed only from its own bytes: one that
/// no source has, one that is another transaction, one that does not
/// spend the lock and one whose witness is neither a claim nor a refund are
/// no spend.
#[tokio::test]
async fn a_named_spender_that_is_not_a_spend_of_the_lock_is_no_spend() {
    let t = OnChain::new(fx::START as u32);
    t.lock().await;
    t.chain.mine(1);
    let junk = BtcTx {
        version: bitcoin::transaction::Version::TWO,
        lock_time: bitcoin::absolute::LockTime::ZERO,
        input: vec![TxIn {
            previous_output: t.outpoint(),
            script_sig: ScriptBuf::new(),
            sequence: Sequence::MAX,
            witness: Witness::from_slice(&[vec![1u8], vec![2u8]]),
        }],
        output: vec![TxOut {
            value: Amount::from_sat(1_000),
            script_pubkey: ScriptBuf::new_op_return([1u8; 4]),
        }],
    };
    let unknown = Txid::from_byte_array([0x77; 32]);
    type Case<'a> = (&'a str, Vec<(Txid, BtcTx)>, Txid);
    let cases: Vec<Case> = vec![
        ("no source has it", Vec::new(), unknown),
        (
            "another transaction under its id",
            vec![(unknown, t.buyer.funding.clone())],
            unknown,
        ),
        ("does not spend the lock", Vec::new(), t.lock_txid()),
        (
            "neither a claim nor a refund",
            vec![(junk.compute_txid(), junk.clone())],
            junk.compute_txid(),
        ),
    ];
    // A Seller with no presigned claims: only the source names a spender.
    let mut h = t.seller.holdings.clone();
    h.btc_claims.clear();
    for (why, raw, spender) in cases {
        let mut s = Twisted::new(&t.chain);
        s.raw = raw;
        s.spender = Some(spender);
        let l = observe(&[Box::new(s) as Box<dyn BtcSource>], &h)
            .await
            .unwrap()
            .lock
            .unwrap();
        assert_eq!(l.spend, None, "{why}");
        assert_eq!(l.confirmations, 1, "{why}");
    }
}

/// The Buyer's lock proven on Bitcoin asks the Seller for its Commit.
#[tokio::test]
async fn a_proven_btc_lock_asks_the_seller_for_its_commit() {
    let t = OnChain::new(fx::START as u32);
    t.lock().await;
    t.chain.mine(1);
    let c = hx::conn();
    hx::account(&c, &fx::seller_master());
    let o = hx::offer(Side::Sell);
    let mut tr = hx::agreed(
        Role::Seller,
        &o.signed,
        relay_msg::new_relay_key(),
        &t.terms,
    );
    let mut h = uncommitted(Role::Seller, &t.terms);
    h.btc_lock = Some(t.buyer.btc_lock.clone());
    tr.holdings = Some(h);
    hx::store_trade(&c, &tr);
    let sources = t.sources();
    let r = tick(&Ctx {
        sources: &sources,
        ..hx::ctx(&c, None, fx::START + 60)
    })
    .await;
    assert_eq!(
        r.events,
        vec![Event::NeedsCommit {
            trade_id: tr.trade_id.clone(),
            deadline: t.terms.seller_fund_deadline,
        }]
    );
    assert_eq!(
        hx::stored(&c, &tr.trade_id).status,
        Some(Status::AwaitingSellerCommit {
            deadline: t.terms.seller_fund_deadline
        })
    );
}
