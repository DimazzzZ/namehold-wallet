//! What the exchange job's tests share: a stored profile, a meeting point
//! that hands over whatever a test queued and records what the job sends, a
//! watchtower that records or refuses, a Bitcoin source that knows nothing,
//! and terms whose relay keys a test holds (the fixture's are thrown away).

use std::sync::Mutex;

use async_trait::async_trait;
use bitcoin::block::Header;
use bitcoin::{Address, BlockHash, OutPoint, Transaction as BtcTx, TxMerkleNode, Txid};
use rusqlite::Connection;
use secp256k1::SecretKey;

use super::exchange_fixture as fx;
use crate::error::AppError;
use crate::exchange_io::btc_source::{BtcSource, Outspend, SourceUtxo};
use crate::exchange_io::job::{uncommitted, Ctx};
use crate::exchange_io::meeting::{MeetingPoint, Watchtower};
use crate::exchange_io::store::{self, OwnOffer, Trade};
use crate::noncustodial::exchange::engine::Role;
use crate::noncustodial::exchange::keys;
use crate::noncustodial::exchange::relay_msg::{
    self, Body, Envelope, Message, Offer, Side, SignedOffer,
};
use crate::noncustodial::exchange::terms::{Terms, TermsDraft};
use crate::noncustodial::exchange::watch::WatchJob;
use crate::noncustodial::hd::ExtendedPrivKey;

pub const P: &str = "p";
pub const HNS: u64 = 1_000_000;

pub fn conn() -> Connection {
    let c = Connection::open_in_memory().unwrap();
    crate::db::migrations::run(&c).unwrap();
    c
}

/// The exchange enabled for profile `p` with `m`'s keys, account 0.
pub fn account(c: &Connection, m: &ExtendedPrivKey) {
    store::insert_account(
        c,
        &store::Account {
            profile_id: P.into(),
            network: fx::NET.as_str().into(),
            btc_xpub: crate::noncustodial::exchange::btc_account::account_xpub(m, fx::NET, 0)
                .unwrap(),
            swap_xpub: keys::branch_xpub(m, fx::NET, 0).unwrap(),
            account: 0,
            next_trade_index: 0,
            next_btc_receive: 0,
            next_btc_change: 0,
        },
        fx::START,
    )
    .unwrap();
}

/// A live offer of `p` on `side`: 1,000 to 10,000 HNS a trade.
pub fn offer(side: Side) -> OwnOffer {
    let key = relay_msg::new_relay_key();
    let signed = Offer {
        version: relay_msg::MSG_VERSION,
        network: fx::NET.as_str().into(),
        side,
        price_msat_per_hns: fx::PRICE,
        min_hns: 1_000 * HNS,
        max_hns: 10_000 * HNS,
        maker_relay_pubkey: relay_msg::relay_pubkey_hex(&key),
        created_at: fx::START,
        expires_at: fx::START + 7 * 24 * 3600,
        nonce: relay_msg::random_hex16(),
    }
    .sign(&key)
    .unwrap();
    OwnOffer {
        id: signed.offer.id(),
        network: fx::NET.as_str().into(),
        side,
        signed,
        relay_key: key,
        live: true,
        last_published_at: None,
        last_error: None,
        total_hns: None,
    }
}

pub fn trade_id(n: u8) -> String {
    format!("{n:02x}").repeat(16)
}

/// A message `from` signed, to the public key `to`.
pub fn envelope(
    from: &SecretKey,
    to: &str,
    offer_id: &str,
    trade_id: &str,
    body: Body,
) -> Envelope {
    Message {
        version: relay_msg::MSG_VERSION,
        network: fx::NET.as_str().into(),
        offer_id: offer_id.into(),
        trade_id: trade_id.into(),
        from: relay_msg::relay_pubkey_hex(from),
        to: to.into(),
        sent_at: fx::START,
        body,
    }
    .sign(from)
    .unwrap()
}

fn pk(k: &SecretKey) -> [u8; 33] {
    secp256k1::PublicKey::from_secret_key(&secp256k1::Secp256k1::new(), k).serialize()
}

/// The fixture trade's terms (index 0 on both wallets) with relay keys the
/// test holds, under `offer_id` and `trade_id`.
pub fn terms_with(
    seller_relay: &SecretKey,
    buyer_relay: &SecretKey,
    offer_id: &str,
    trade_id: &str,
) -> Terms {
    let b = keys::trade_keys(&fx::buyer_master(), fx::NET, 0, 0).unwrap();
    let s = keys::trade_keys(&fx::seller_master(), fx::NET, 0, 0).unwrap();
    Terms::from_draft(
        &TermsDraft {
            network: fx::NET.as_str(),
            offer_id,
            trade_id,
            hns_amount: fx::HNS_AMOUNT,
            price_msat_per_hns: fx::PRICE,
            hash: b.hash(&fx::NONCE),
            seller_hns_refund_pubkey: s.hns_pubkey,
            buyer_hns_claim_pubkey: b.hns_pubkey,
            buyer_btc_refund_pubkey: b.btc_pubkey,
            seller_btc_claim_pubkey: s.btc_pubkey,
            seller_relay_pubkey: pk(seller_relay),
            buyer_relay_pubkey: pk(buyer_relay),
            start: fx::START,
        },
        &fx::policy(),
    )
    .unwrap()
}

/// A trade of `offer` with `terms` agreed and nothing committed, `me` its
/// relay key.
pub fn agreed(role: Role, offer: &SignedOffer, me: SecretKey, terms: &Terms) -> Trade {
    Trade {
        profile_id: P.into(),
        trade_id: terms.trade_id.clone(),
        network: fx::NET.as_str().into(),
        role,
        maker: false,
        offer: offer.clone(),
        trade_index: 0,
        relay_key: me,
        counterparty_key: None,
        hns_amount: terms.hns_amount,
        btc_sats: terms.btc_amount,
        price_msat: terms.price_msat_per_hns,
        terms: Some(terms.clone()),
        holdings: Some(uncommitted(role, terms)),
        status: None,
        declined: None,
        last_error: None,
        watchtower: "none".into(),
        hns_lock: None,
        request: None,
        secret_nonce: None,
        terminal_at: None,
        finished: false,
        version: 0,
        created_at: fx::START,
        updated_at: fx::START,
    }
}

pub fn store_trade(c: &Connection, t: &Trade) {
    let mut t = t.clone();
    store::insert_trade(c, &t).unwrap();
    assert!(store::update_trade(c, &mut t, fx::START).unwrap());
}

pub fn stored(c: &Connection, id: &str) -> Trade {
    store::trade(c, P, id).unwrap().unwrap()
}

/// A meeting point that hands every queued message to the first inbox
/// read, whatever its key, and records what the job writes. Each `fail_*`
/// makes that call fail.
#[derive(Default)]
pub struct Point {
    pub queue: Mutex<Vec<Envelope>>,
    pub sent: Mutex<Vec<Envelope>>,
    pub published: Mutex<Vec<String>>,
    pub withdrawn: Mutex<Vec<String>>,
    pub fail_inbox: bool,
    pub fail_send: bool,
    pub fail_publish: bool,
    /// How long each inbox read takes (tokio time).
    pub inbox_delay: Option<std::time::Duration>,
}

impl Point {
    pub fn with(msgs: Vec<Envelope>) -> Point {
        Point {
            queue: Mutex::new(msgs),
            ..Default::default()
        }
    }

    pub fn sent_bodies(&self) -> Vec<Body> {
        self.sent
            .lock()
            .unwrap()
            .iter()
            .map(|e| e.message.body.clone())
            .collect()
    }
}

#[async_trait]
impl MeetingPoint for Point {
    async fn publish_offer(&self, o: &SignedOffer, _key: &SecretKey) -> Result<(), AppError> {
        if self.fail_publish {
            return Err(AppError::Rpc("the relay is down".into()));
        }
        self.published.lock().unwrap().push(o.offer.id());
        Ok(())
    }
    async fn withdraw_offer(
        &self,
        o: &SignedOffer,
        _signature: &str,
        _key: &SecretKey,
    ) -> Result<(), AppError> {
        self.withdrawn.lock().unwrap().push(o.offer.id());
        Ok(())
    }
    async fn offers(
        &self,
        _network: &str,
        _now: u64,
    ) -> Result<(Vec<SignedOffer>, usize), AppError> {
        Ok((Vec::new(), 0))
    }
    async fn send(&self, e: &Envelope, key: &SecretKey) -> Result<(), AppError> {
        if self.fail_send {
            return Err(AppError::Rpc("the relay refused the message".into()));
        }
        assert_eq!(relay_msg::relay_pubkey_hex(key), e.message.from);
        assert!(e.verify(), "the job sent an unsigned message");
        self.sent.lock().unwrap().push(e.clone());
        Ok(())
    }
    async fn inbox(
        &self,
        _key: &SecretKey,
        _network: &str,
        _cursor: Option<&str>,
    ) -> Result<(Vec<Envelope>, Option<String>), AppError> {
        if let Some(d) = self.inbox_delay {
            tokio::time::sleep(d).await;
        }
        if self.fail_inbox {
            return Err(AppError::Rpc("the relay is unreachable".into()));
        }
        Ok((std::mem::take(&mut *self.queue.lock().unwrap()), None))
    }
}

/// A watchtower that takes every job, or refuses every one.
#[derive(Default)]
pub struct Tower {
    pub refuse: bool,
    pub jobs: Mutex<Vec<WatchJob>>,
}

#[async_trait]
impl Watchtower for Tower {
    async fn watch(&self, job: &WatchJob) -> Result<String, AppError> {
        if self.refuse {
            return Err(AppError::Rpc("the watchtower is full".into()));
        }
        self.jobs.lock().unwrap().push(job.clone());
        Ok("job".into())
    }
}

/// A Bitcoin source that reads (tip 200 at `mtp`) and knows no
/// transaction: the BTC lock is "not seen", never "could not check". Sends
/// are recorded, or refused with `refuse_sends`.
#[derive(Default)]
pub struct BlindBtc {
    pub mtp: u64,
    pub refuse_sends: bool,
    pub sent: std::sync::Arc<Mutex<Vec<String>>>,
}

fn none<T>() -> Result<T, AppError> {
    Err(AppError::Rpc("blind source".into()))
}

#[async_trait]
impl BtcSource for BlindBtc {
    fn label(&self) -> String {
        "blind".into()
    }
    async fn tip(&self) -> Result<(u64, u64), AppError> {
        Ok((200, self.mtp))
    }
    async fn raw_tx(&self, _txid: &Txid) -> Result<Option<BtcTx>, AppError> {
        Ok(None)
    }
    async fn tx_block(&self, _txid: &Txid) -> Result<Option<(u64, BlockHash)>, AppError> {
        Ok(None)
    }
    async fn merkle(
        &self,
        _txid: &Txid,
        _block: &BlockHash,
    ) -> Result<(Vec<TxMerkleNode>, u32), AppError> {
        none()
    }
    async fn header_at(&self, _height: u64) -> Result<Header, AppError> {
        none()
    }
    async fn header(&self, _hash: &BlockHash) -> Result<Header, AppError> {
        none()
    }
    async fn outspend(&self, _o: &OutPoint) -> Result<Option<Outspend>, AppError> {
        Ok(None)
    }
    async fn utxos(&self, _address: &Address) -> Result<Vec<SourceUtxo>, AppError> {
        Ok(Vec::new())
    }
    async fn fee_rate(&self) -> Result<u64, AppError> {
        Ok(2)
    }
    async fn broadcast(&self, tx_hex: &str) -> Result<Txid, AppError> {
        if self.refuse_sends {
            return Err(AppError::Rpc("the source refused the transaction".into()));
        }
        self.sent.lock().unwrap().push(tx_hex.to_owned());
        let tx: BtcTx = bitcoin::consensus::deserialize(&hex::decode(tx_hex).unwrap()).unwrap();
        Ok(tx.compute_txid())
    }
}

/// A context for profile `p` at `now`, with `relay` and nothing else.
pub fn ctx<'a>(c: &'a Connection, relay: Option<&'a dyn MeetingPoint>, now: u64) -> Ctx<'a> {
    Ctx {
        conn: c,
        profile_id: P,
        network: fx::NET,
        policy: fx::policy(),
        node: None,
        sources: &[],
        relay,
        watchtower: None,
        now,
    }
}
