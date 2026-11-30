//! The BTC account's coins (`exchange_io/btc_wallet.rs`) read from stub
//! sources: one source, none, every one refusing, and two reads at once.
//! The HTTP side of the same reads is in `exchange_balance_tests`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use bitcoin::block::Header;
use bitcoin::{Address, BlockHash, OutPoint, Transaction, TxMerkleNode, Txid};

use super::exchange_fixture as fx;
use crate::error::AppError;
use crate::exchange_io::btc_source::{BtcSource, Outspend, SourceUtxo};
use crate::exchange_io::btc_wallet;
use crate::exchange_io::store::Account;
use crate::noncustodial::exchange::{btc_account, keys};

/// A source that answers only `utxos`: one coin on the first receive
/// address, nothing elsewhere; or refuses every address. It can hold its
/// first answer until `release` is notified.
struct Stub {
    refuse: Option<&'static str>,
    asked: Arc<AtomicUsize>,
    gate: Option<(tokio::sync::watch::Sender<bool>, Arc<tokio::sync::Notify>)>,
}

fn stub() -> Stub {
    Stub {
        refuse: None,
        asked: Arc::new(AtomicUsize::new(0)),
        gate: None,
    }
}

fn refusing(why: &'static str) -> Stub {
    Stub {
        refuse: Some(why),
        ..stub()
    }
}

fn unused<T>() -> Result<T, AppError> {
    unreachable!("the coin scan asks only for utxos")
}

fn first_receive() -> Address {
    fx::btc_address(&fx::buyer_master(), btc_account::BRANCH_RECEIVE, 0)
}

const COIN_TXID: &str = "6bb38c22ead17f91a5bc7a217a0d4bd4b0f5f807f8de47179539938585b21929";

#[async_trait]
impl BtcSource for Stub {
    fn label(&self) -> String {
        "stub".into()
    }
    async fn tip(&self) -> Result<(u64, u64), AppError> {
        unused()
    }
    async fn raw_tx(&self, _: &Txid) -> Result<Option<Transaction>, AppError> {
        unused()
    }
    async fn tx_block(&self, _: &Txid) -> Result<Option<(u64, BlockHash)>, AppError> {
        unused()
    }
    async fn merkle(&self, _: &Txid, _: &BlockHash) -> Result<(Vec<TxMerkleNode>, u32), AppError> {
        unused()
    }
    async fn header_at(&self, _: u64) -> Result<Header, AppError> {
        unused()
    }
    async fn header(&self, _: &BlockHash) -> Result<Header, AppError> {
        unused()
    }
    async fn outspend(&self, _: &OutPoint) -> Result<Option<Outspend>, AppError> {
        unused()
    }
    async fn utxos(&self, address: &Address) -> Result<Vec<SourceUtxo>, AppError> {
        if self.asked.fetch_add(1, Ordering::SeqCst) == 0 {
            if let Some((started, release)) = &self.gate {
                started.send_replace(true);
                release.notified().await;
            }
        }
        if let Some(why) = self.refuse {
            return Err(AppError::Other(why.into()));
        }
        if *address != first_receive() {
            return Ok(Vec::new());
        }
        Ok(vec![SourceUtxo {
            outpoint: OutPoint {
                txid: COIN_TXID.parse().unwrap(),
                vout: 1,
            },
            value: 123_789,
            height: Some(120),
        }])
    }
    async fn fee_rate(&self) -> Result<u64, AppError> {
        unused()
    }
    async fn broadcast(&self, _: &str) -> Result<Txid, AppError> {
        unused()
    }
}

fn account(profile: &str) -> Account {
    let m = fx::buyer_master();
    Account {
        profile_id: profile.into(),
        network: "regtest".into(),
        btc_xpub: btc_account::account_xpub(&m, fx::NET, 0).unwrap(),
        swap_xpub: keys::branch_xpub(&m, fx::NET, 0).unwrap(),
        account: 0,
        next_trade_index: 0,
        next_btc_receive: 0,
        next_btc_change: 0,
    }
}

fn the_coin() -> btc_account::BtcCoin {
    btc_account::BtcCoin {
        txid: COIN_TXID.into(),
        vout: 1,
        value: 123_789,
        branch: btc_account::BRANCH_RECEIVE,
        index: 0,
        height: Some(120),
    }
}

/// One source: every scanned address of both branches is asked once.
#[tokio::test]
async fn one_source_scans_both_branches_up_to_the_gap_limit() {
    let s = stub();
    let coins = btc_wallet::coins(&s, &account("one"), fx::NET)
        .await
        .unwrap();
    assert_eq!(coins, vec![the_coin()]);
    assert_eq!(
        s.asked.load(Ordering::SeqCst),
        2 * btc_account::GAP_LIMIT as usize
    );
}

/// The scan goes past the last address handed out, by the gap limit.
#[tokio::test]
async fn handed_out_addresses_widen_the_scan() {
    let s = stub();
    let mut a = account("wide");
    a.next_btc_receive = 3;
    a.next_btc_change = 1;
    btc_wallet::coins(&s, &a, fx::NET).await.unwrap();
    assert_eq!(
        s.asked.load(Ordering::SeqCst),
        2 * btc_account::GAP_LIMIT as usize + 4
    );
}

/// One source that refuses: its own error, not wrapped in a list.
#[tokio::test]
async fn a_single_refusing_source_gives_its_own_error() {
    let e = btc_wallet::coins(&refusing("HTTP 503"), &account("bad"), fx::NET)
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("HTTP 503"), "{e}");
    assert!(!e.contains("no Bitcoin source could be read"), "{e}");
}

#[tokio::test]
async fn no_source_set_is_refused_before_any_read() {
    let e = btc_wallet::coins_from_any(&[], &account("none"), fx::NET)
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("no Bitcoin source is set"), "{e}");
}

/// Every source refusing an address fails the read and names each refusal.
#[tokio::test]
async fn every_source_refusing_names_each_refusal() {
    let srcs: Vec<Box<dyn BtcSource>> =
        vec![Box::new(refusing("first")), Box::new(refusing("second"))];
    let e = btc_wallet::coins_from_any(&srcs, &account("all"), fx::NET)
        .await
        .unwrap_err()
        .to_string();
    assert!(e.starts_with("no Bitcoin source could be read: "), "{e}");
    assert!(e.contains("first; ") && e.contains("second"), "{e}");
}

/// A read that starts while another of the same account is under way waits
/// for it and takes its answer: the sources are asked for one scan only.
#[tokio::test]
async fn a_read_that_arrives_during_another_takes_its_answer() {
    let (started, _) = tokio::sync::watch::channel(false);
    let release = Arc::new(tokio::sync::Notify::new());
    let mut seen = started.subscribe();
    let mut seen_too = started.subscribe();
    let s = Stub {
        gate: Some((started, release.clone())),
        ..stub()
    };
    let asked = s.asked.clone();
    let srcs: Vec<Box<dyn BtcSource>> = vec![Box::new(s)];
    let acct = account("shared-read");
    let names = "stub-a-read-that-arrives";

    let (a, b, ()) = tokio::join!(
        btc_wallet::coins_shared(&srcs, names, &acct, fx::NET),
        async {
            // The first read is scanning: this one arrives during it.
            seen.wait_for(|v| *v).await.unwrap();
            btc_wallet::coins_shared(&srcs, names, &acct, fx::NET).await
        },
        async {
            seen_too.wait_for(|v| *v).await.unwrap();
            // The second read is waiting by now; let the first one finish.
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            release.notify_one();
        }
    );
    assert_eq!(a.unwrap(), vec![the_coin()]);
    assert_eq!(b.unwrap(), vec![the_coin()]);
    assert_eq!(
        asked.load(Ordering::SeqCst),
        2 * btc_account::GAP_LIMIT as usize
    );
}
