//! Light mode against real hsd nodes (spec 2026-12-07). **Skipped unless
//! `HNS_IT_LIGHT_URL` is set.** `scripts/regtest.sh start-light` starts the
//! pair: a regtest full node serving BIP37 and an SPV node, wallet plugin on,
//! that peers only with it. The test mines on the full node and drives the app
//! against the SPV node only: the first sync makes the watch-only wallet, the
//! node rescans, a second sync reads the coins, and a send goes out through
//! the SPV node and is confirmed from its wallet.
//!
//! The exchange in light mode (spec 2026-12-08, R3, R4, R6) is proven here
//! too, with the exchange's own HNS lock and its own reading of it
//! (`hns_observe::observe`) over the app's light client: a lock whose address
//! the light wallet followed in time, one it began to follow too late, and
//! the other side's claim with the secret in its witness. The SPV node is
//! read only after the blocks it is asked about are mined and its wallets
//! have them: what it shows of its peers' mempool is not reliable. (That the
//! full node's mempool took a lock or a claim is asserted, as a step of the
//! setup.)

use sha2::{Digest, Sha256};
use tauri::Manager;

use crate::commands::sync::{run_sync_steps, SyncCaller, SyncStatus};
use crate::commands::tx::{
    broadcast_tx_draft, build_send_hns_draft, get_write_capability, refresh_tx_confirmations,
    sign_tx_draft_inner,
};
use crate::db;
use crate::exchange_io::hns_observe;
use crate::noncustodial::exchange::engine::HnsSeen;
use crate::noncustodial::exchange::hns_htlc;
use crate::noncustodial::exchange::script::HtlcParams;
use crate::noncustodial::exchange::terms::Terms;
use crate::noncustodial::network::Network;
use crate::noncustodial::rpc::{ChainSource, NodeRpcClient};
use crate::noncustodial::spv_wallet::{
    hsd_account_key, wallet_url_for_node, SpvWallet, LIGHT_FILTER_SETTLE,
};
use crate::noncustodial::tx::Outpoint;
use crate::noncustodial::tx_evidence::Taken;
use crate::tests::live_exchange_it::{addr, fund, key, lock_tx, mine, pubkey, send, terms_for};
use crate::tests::live_node_it::{
    account_xpub_at, draft_status, file_backed_app_as, leaf00_at, unique_acct, unlock_as,
};
use crate::AppState;

fn light_env() -> Option<(String, String, String)> {
    let get = |k: &str| std::env::var(k).ok().filter(|s| !s.trim().is_empty());
    Some((
        get("HNS_IT_LIGHT_FULL_URL")?,
        get("HNS_IT_LIGHT_URL")?,
        get("HNS_IT_LIGHT_API_KEY").unwrap_or_default(),
    ))
}

/// Poll `cond` every half second for up to a minute.
async fn wait_for<F, Fut>(what: &str, mut cond: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    for _ in 0..120 {
        if cond().await {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
    panic!("timed out waiting for {what}");
}

async fn spv_caught_up(full: &NodeRpcClient, spv: &NodeRpcClient) -> bool {
    match (
        full.get_blockchain_info().await,
        spv.get_blockchain_info().await,
    ) {
        (Ok(f), Ok(s)) => s.blocks >= f.blocks,
        _ => false,
    }
}

async fn sync(db_path: &std::path::Path, profile: &str) -> SyncStatus {
    let status = std::sync::Arc::new(tokio::sync::Mutex::new(SyncStatus::default()));
    run_sync_steps(&status, db_path.to_str().unwrap(), profile, SyncCaller::App).await;
    let s = status.lock().await.clone();
    s
}

#[tokio::test]
async fn live_light_mode_syncs_sends_and_confirms_through_the_spv_node() {
    let Some((full_url, spv_url, key)) = light_env() else {
        eprintln!("skip live_light_mode: set HNS_IT_LIGHT_URL (scripts/regtest.sh start-light)");
        return;
    };
    let full = NodeRpcClient::new(&full_url, &key, ChainSource::LocalNode);
    let spv = NodeRpcClient::new(&spv_url, &key, ChainSource::SpvNode);
    let acct = unique_acct();
    let (addr, _, _) = leaf00_at(acct);
    // A profile of this run's own: the SPV node keeps the light wallet it
    // makes for a profile, and one an earlier run made follows another key.
    let profile = crate::commands::secure_prompt::random_id();
    let (db_path, app) = file_backed_app_as(&spv_url, &key, acct, &profile);
    {
        let state = app.state::<AppState>();
        let conn = state.db.lock().unwrap();
        db::queries::set_setting(&conn, "node_mode", "spv").unwrap();
    }

    full.generate_to_address(101, &addr).await.expect("fund");
    wait_for("the SPV node to reach the tip", || {
        spv_caught_up(&full, &spv)
    })
    .await;

    // First sync: the watch-only wallet is made and the node rescans.
    let first = sync(&db_path, &profile).await;
    // The rescan resets the SPV chain, so the node is behind for the rest of
    // this run and regtest has no explorer to stand in: only those errors.
    assert!(
        first.errors.iter().all(|e| e.contains("not synced")),
        "first sync: {:?}",
        first.errors
    );
    let wallet = SpvWallet::new(&wallet_url_for_node(&spv_url).unwrap(), &key, &profile);
    assert!(
        wallet.exists().await.unwrap(),
        "the first sync makes the wallet"
    );
    wait_for("the rescan to find the coinbases", || async {
        wallet.coins().await.map(|c| !c.is_empty()).unwrap_or(false)
    })
    .await;
    wait_for("the SPV node to finish the rescan", || {
        spv_caught_up(&full, &spv)
    })
    .await;

    // hsd serves a wallet's history a hundred transactions a request: the
    // light client reads past the first page (101 coinbases pay the address).
    wait_for("the history to be read to its end", || async {
        wallet.history().await.is_ok_and(|h| h.len() >= 101)
    })
    .await;

    // Second sync: the coins come from the wallet, and the app may send.
    let second = sync(&db_path, &profile).await;
    assert!(second.errors.is_empty(), "second sync: {:?}", second.errors);
    unlock_as(&app, &profile);
    let cap = get_write_capability(app.state()).await.expect("cap");
    assert!(cap.can_write, "light mode sends: {:?}", cap.reason);

    let draft = build_send_hns_draft(app.state(), addr.clone(), 100_000, Some(1), None)
        .await
        .expect("build send");
    sign_tx_draft_inner(&app.state(), &draft.id)
        .await
        .expect("sign");
    let bc = broadcast_tx_draft(app.state(), draft.id.clone())
        .await
        .expect("broadcast through the SPV node");
    assert_eq!(bc.status, "broadcasted");
    let txid = draft_status(&app, &draft.id)
        .txid
        .expect("a broadcast draft has its txid");
    // The SPV node relayed it: the full node's mempool holds it.
    wait_for("the full node to receive the send", || async {
        full.get_raw_transaction(&txid).await.is_ok()
    })
    .await;

    full.generate_to_address(1, &addr).await.expect("mine 1");
    wait_for("the SPV wallet to see the send mined", || async {
        wallet
            .raw_transaction(&txid)
            .await
            .ok()
            .flatten()
            .is_some_and(|t| !t["blockhash"].is_null())
    })
    .await;
    let r = refresh_tx_confirmations(app.state(), None)
        .await
        .expect("refresh");
    assert_eq!(r["confirmed"], serde_json::json!(1), "{r}");
    assert_eq!(draft_status(&app, &draft.id).status, "confirmed");
    let _ = std::fs::remove_file(&db_path);
}

const NET: Network = Network::Regtest;

/// The light stand as the exchange's tests use it: the full node, and the
/// app's light client over a light wallet of this test's own (a profile id
/// and an account no other test has, so no test reads another's wallet).
struct LightStand {
    full: NodeRpcClient,
    full_url_: String,
    spv_url: String,
    /// The SPV node read as light mode reads it: through `wallet`.
    spv: NodeRpcClient,
    wallet: SpvWallet,
    wallet_url: String,
    key: String,
}

async fn light_stand() -> Option<LightStand> {
    let (full_url, spv_url, key) = light_env()?;
    let full = NodeRpcClient::new(&full_url, &key, ChainSource::LocalNode);
    let wallet_url = wallet_url_for_node(&spv_url).unwrap();
    let profile = crate::commands::secure_prompt::random_id();
    let wallet = SpvWallet::new(&wallet_url, &key, &profile);
    wallet
        .create_watch(&hsd_account_key(NET, &account_xpub_at(unique_acct())).unwrap())
        .await
        .expect("the light wallet is made");
    let spv =
        NodeRpcClient::new(&spv_url, &key, ChainSource::SpvNode).with_spv_wallet(wallet.clone());
    Some(LightStand {
        full,
        full_url_: full_url,
        spv_url: spv_url.clone(),
        spv,
        wallet,
        wallet_url,
        key,
    })
}

impl LightStand {
    fn full_url(&self) -> String {
        self.full_url_.clone()
    }

    /// A second profile's light client on the same SPV node: its own light
    /// wallet, under an id and an account no other test has.
    async fn another_light_client(&self) -> (NodeRpcClient, SpvWallet) {
        let profile = crate::commands::secure_prompt::random_id();
        let wallet = SpvWallet::new(&self.wallet_url, &self.key, &profile);
        wallet
            .create_watch(&hsd_account_key(NET, &account_xpub_at(unique_acct())).unwrap())
            .await
            .expect("the second light wallet is made");
        let client = NodeRpcClient::new(&self.spv_url, &self.key, ChainSource::SpvNode)
            .with_spv_wallet(wallet.clone());
        (client, wallet)
    }

    /// The height the SPV node's wallets have processed (`getwalletinfo`,
    /// the wallet database's own height, whichever wallet is selected).
    async fn wallet_height(&self) -> Option<i64> {
        // `None` (no answer yet) only keeps `settle` polling.
        let reply: serde_json::Value = reqwest::Client::new()
            .post(&self.wallet_url)
            .basic_auth("x", Some(&self.key))
            .json(&serde_json::json!({ "method": "getwalletinfo", "params": [] }))
            .send()
            .await
            .ok()?
            .json()
            .await
            .ok()?;
        reply.pointer("/result/height")?.as_i64()
    }

    /// Wait until the SPV node and its wallets have every block the full
    /// node has: only then is "the light wallet does not have it" an answer.
    async fn settle(&self) {
        wait_for("the SPV node and its wallets to reach the tip", || async {
            let Ok(tip) = self.full.get_blockchain_info().await else {
                return false;
            };
            spv_caught_up(&self.full, &self.spv).await
                && self.wallet_height().await == Some(tip.blocks)
        })
        .await;
    }

    async fn mine(&self, n: u32) {
        mine(&self.full, n, &addr(&key("miner"))).await;
        self.settle().await;
    }

    async fn seen_by_spv(&self, t: &Terms) -> HnsSeen {
        hns_observe::observe(&self.spv, t, None, false)
            .await
            .expect("the light client reads a watched lock address")
    }

    async fn seen_by_full(&self, t: &Terms) -> HnsSeen {
        hns_observe::observe(&self.full, t, None, false)
            .await
            .unwrap()
    }
}

/// The exchange's HNS lock parameters with keys of this run, its refund a
/// day ahead of the chain's median time.
async fn lock_params(full: &NodeRpcClient, secret: &[u8; 32], label: &str) -> HtlcParams {
    let mtp = full
        .get_blockchain_info()
        .await
        .unwrap()
        .mediantime
        .unwrap();
    HtlcParams {
        hash: Sha256::digest(secret).into(),
        claim_pubkey: pubkey(&key(&format!("{label} buyer claim"))),
        refund_pubkey: pubkey(&key(&format!("{label} seller refund"))),
        refund_lock_time: hns_htlc::encode_time_lock(mtp + 86_400).unwrap(),
    }
}

/// R3 and R6 against real hsd: the light wallet takes the lock address (twice
/// without an error, and says it watches it), and the exchange's reading of
/// the lock on the SPV node is the full node's: the lock once mined, a
/// coinbase output that is no lock, and the claim with the secret.
#[tokio::test]
async fn live_a_watched_lock_and_its_claim_are_seen_through_the_spv_node() {
    let Some(stand) = light_stand().await else {
        eprintln!(
            "skip live_a_watched_lock: set HNS_IT_LIGHT_URL (scripts/regtest.sh start-light)"
        );
        return;
    };
    let secret: [u8; 32] = Sha256::digest(key("light secret").secret_bytes()).into();
    let claim_key = key("light buyer claim");
    let p = HtlcParams {
        claim_pubkey: pubkey(&claim_key),
        ..lock_params(&stand.full, &secret, "watched").await
    };
    let value = 1_000_000_000;
    let terms = terms_for(&p, value);
    let lock_addr = hns_htlc::lock_address(NET, &p).unwrap();
    let seller = key("light seller funds");
    let coins = fund(&stand.full, &seller, value + 200_000).await;

    // The address is not the wallet's own: it is followed once told, and
    // telling it again is no error.
    assert!(!stand.wallet.watches(&lock_addr).await.unwrap());
    let unwatched = hns_observe::observe(&stand.spv, &terms, None, false)
        .await
        .expect_err("an address the light wallet does not watch is not read as an empty one");
    assert!(
        unwatched.to_string().contains("does not watch"),
        "{unwatched}"
    );
    // A wallet the plugin cannot select gives no answer, never "not watched".
    let missing = SpvWallet::new(&stand.wallet_url, &stand.key, "no-such-profile")
        .watches(&lock_addr)
        .await
        .expect_err("a wallet the node lacks says nothing about an address");
    assert!(
        missing.to_string().contains("Wallet not found"),
        "{missing}"
    );
    assert!(stand.wallet.watch_address(&lock_addr).await.unwrap());
    assert!(stand.wallet.watches(&lock_addr).await.unwrap());
    assert!(
        !stand.wallet.watch_address(&lock_addr).await.unwrap(),
        "the second time adds nothing and is no error"
    );
    // A second lock address, for a lock a miner makes.
    let mined = lock_params(&stand.full, &secret, "mined").await;
    let mined_addr = hns_htlc::lock_address(NET, &mined).unwrap();
    assert!(stand.wallet.watch_address(&mined_addr).await.unwrap());
    tokio::time::sleep(LIGHT_FILTER_SETTLE).await;
    stand.settle().await;
    assert!(stand.seen_by_spv(&terms).await.lock.is_none());

    // The Seller locks through the full node; one block later the light
    // client reads the lock exactly as the full node does.
    let funding = lock_tx(&seller, &coins, &p, value);
    assert_eq!(send(&stand.full, &funding).await, Taken::Yes);
    stand.mine(1).await;
    let seen = stand.seen_by_spv(&terms).await;
    assert_eq!(seen, stand.seen_by_full(&terms).await);
    let lock = seen.lock.expect("the SPV node shows the lock once mined");
    assert_eq!(lock.outpoint.txid, funding.txid());
    assert_eq!(lock.outpoint.vout, 0);
    assert_eq!(lock.confirmations, 1);
    assert!(lock.spend.is_none());
    assert!(!seen.mismatched_payment);

    // A coinbase output with the lock's script is no lock on either node.
    mine(&stand.full, 1, &mined_addr).await;
    stand.settle().await;
    let reward = stand.full.get_coins_by_address(&mined_addr).await.unwrap();
    let mined_terms = terms_for(&mined, reward[0].value as u64);
    let seen = stand.seen_by_spv(&mined_terms).await;
    assert_eq!(seen, stand.seen_by_full(&mined_terms).await);
    assert!(
        seen.lock.is_none(),
        "a coinbase output was taken as the lock"
    );
    assert!(seen.mismatched_payment);

    // The Buyer claims through the full node: once mined, the SPV node shows
    // the spend with a secret that hashes to the trade's hash.
    let payout = addr(&key("light buyer payout"));
    let claim = hns_htlc::sign_claim(NET, &p, value, &claim_key, &payout, 20_000).unwrap();
    let mut h = [0u8; 32];
    hex::decode_to_slice(funding.txid(), &mut h).unwrap();
    let claim = claim
        .finish(NET, &p, Outpoint { hash: h, index: 0 }, &secret)
        .unwrap();
    assert_eq!(send(&stand.full, &claim).await, Taken::Yes);
    stand.mine(1).await;
    let seen = stand.seen_by_spv(&terms).await;
    assert_eq!(seen, stand.seen_by_full(&terms).await);
    let spend = seen
        .lock
        .unwrap()
        .spend
        .expect("the claim is seen once mined");
    assert_eq!(spend.txid, claim.txid());
    assert_eq!(spend.confirmations, 1);
    let revealed = seen.revealed.expect("the witness carries the secret");
    assert_eq!(spend.secret, Some(revealed));
    assert_eq!(hex::encode(Sha256::digest(revealed)), terms.hash);
}

/// R4 against real hsd: a lock mined before the light wallet followed its
/// address is not there, whatever comes after, until the node rereads the
/// chain from below it.
#[tokio::test]
async fn live_a_lock_mined_before_it_was_watched_is_found_by_a_reread() {
    let Some(stand) = light_stand().await else {
        eprintln!(
            "skip live_a_lock_mined_before: set HNS_IT_LIGHT_URL (scripts/regtest.sh start-light)"
        );
        return;
    };
    let secret: [u8; 32] = Sha256::digest(key("late secret").secret_bytes()).into();
    let p = lock_params(&stand.full, &secret, "late").await;
    let value = 700_000_000;
    let terms = terms_for(&p, value);
    let lock_addr = hns_htlc::lock_address(NET, &p).unwrap();
    let seller = key("late seller funds");
    let coins = fund(&stand.full, &seller, value + 200_000).await;

    // The lock is mined first.
    let funding = lock_tx(&seller, &coins, &p, value);
    assert_eq!(send(&stand.full, &funding).await, Taken::Yes);
    stand.mine(1).await;
    let lock_height = stand.full.get_blockchain_info().await.unwrap().blocks;

    // Watched too late: the node has passed the lock's block, and the blocks
    // that follow do not bring it.
    assert!(stand.wallet.watch_address(&lock_addr).await.unwrap());
    tokio::time::sleep(LIGHT_FILTER_SETTLE).await;
    stand.mine(2).await;
    let before = stand.seen_by_spv(&terms).await;
    assert!(
        before.lock.is_none(),
        "a lock mined before its address was watched is not seen without a reread"
    );
    assert!(!before.mismatched_payment);

    // The reread from below the lock finds it.
    stand
        .wallet
        .rescan(u32::try_from(lock_height - 1).unwrap())
        .await
        .expect("the reread is asked for");
    wait_for("the reread to bring the lock", || async {
        matches!(
            hns_observe::observe(&stand.spv, &terms, None, false).await,
            Ok(seen) if seen.lock.is_some()
        )
    })
    .await;
    stand.settle().await;
    let after = stand.seen_by_spv(&terms).await;
    assert_eq!(after, stand.seen_by_full(&terms).await);
    let lock = after.lock.unwrap();
    assert_eq!(lock.outpoint.txid, funding.txid());
    assert_eq!(lock.confirmations, 3);
}

// ------------------------------------------------------------ a trade

use crate::exchange_io::btc_source::BtcSource;
use crate::exchange_io::job::{self, Ctx};
use crate::exchange_io::meeting::{MeetingPoint, Watchtower};
use crate::exchange_io::store::{self, Trade};
use crate::exchange_io::{btc_wallet, runner};
use crate::noncustodial::exchange::engine::{LockRef, Role, Status};
use crate::noncustodial::exchange::policy::Policy;
use crate::noncustodial::exchange::relay_msg::{
    self, Body, LockAnnouncement, Message, Offer, Side, TakeRequest,
};
use crate::noncustodial::exchange::terms::TermsDraft;
use crate::noncustodial::exchange::{btc_account, btc_htlc, commit, keys};
use crate::noncustodial::node_rpc::NodeRpc;
use crate::tests::exchange_fake_btc::{FakeBtc, FakeRelay};
use crate::tests::exchange_fixture as fx;

const LIGHT_SELLER: &str = "light-seller";
const FULL_BUYER: &str = "full-buyer";

fn unix_now() -> u64 {
    crate::exchange_io::env::now_secs()
}

fn enable_exchange(
    c: &rusqlite::Connection,
    profile: &str,
    m: &crate::noncustodial::hd::ExtendedPrivKey,
) {
    store::insert_account(
        c,
        &store::Account {
            profile_id: profile.into(),
            network: NET.as_str().into(),
            btc_xpub: btc_account::account_xpub(m, NET, 0).unwrap(),
            swap_xpub: keys::branch_xpub(m, NET, 0).unwrap(),
            account: 0,
            next_trade_index: 0,
            next_btc_receive: 0,
            next_btc_change: 0,
        },
        unix_now(),
    )
    .unwrap();
}

#[allow(clippy::too_many_arguments)]
async fn tick_as(
    c: &rusqlite::Connection,
    profile: &str,
    node: &dyn NodeRpc,
    srcs: &[Box<dyn BtcSource>],
    relay: &FakeRelay,
    watch: &FakeRelay,
    now: u64,
) {
    let r = job::tick(&Ctx {
        conn: c,
        profile_id: profile,
        network: NET,
        policy: Policy::for_network(NET),
        node: Some(node),
        sources: srcs,
        relay: Some(relay as &dyn MeetingPoint),
        watchtower: Some(watch as &dyn Watchtower),
        now,
    })
    .await;
    for e in &r.errors {
        eprintln!("{profile}: {e}");
    }
}

fn the_trade(c: &rusqlite::Connection, profile: &str) -> Trade {
    let mut v = store::trades(c, profile).unwrap();
    assert_eq!(v.len(), 1, "{profile} has one trade");
    v.remove(0)
}

/// Wait until the full node's mempool or chain has `txid`: a transaction
/// sent through the SPV node is relayed to it.
async fn relayed(full: &NodeRpcClient, txid: &str) {
    wait_for("the full node to receive the transaction", || async {
        full.get_raw_transaction(txid).await.is_ok()
    })
    .await;
}

/// The Seller's HNS lock of `terms`, funded by coinbases to a key of this
/// run (mined on the full node), and its Commit as the app signs it.
async fn sellers_commit(
    stand: &LightStand,
    terms: &Terms,
    btc_lock: &LockRef,
    btc_claim_to: &bitcoin::Address,
) -> (crate::noncustodial::tx::Transaction, commit::SellerCommit) {
    let hp = terms.hns_params().unwrap();
    let funder = key("light seller funds");
    let coins = fund(&stand.full, &funder, terms.hns_amount + 200_000).await;
    let funding = lock_tx(&funder, &coins, &hp, terms.hns_amount);
    let sc = commit::seller_commit(&commit::SellerCommitInput {
        master: &fx::seller_master(),
        account: 0,
        trade_index: 0,
        terms,
        policy: &Policy::for_network(NET),
        hns_funding: &funding,
        btc_lock,
        hns_rate: 1,
        hns_refund_to: &fx::hns_address(&fx::seller_master(), 901),
        btc_rate: 1,
        btc_claim_to,
    })
    .unwrap();
    (funding, sc)
}

/// Send `hex` the way the Seller's job does, through the SPV node.
async fn send_through_spv(stand: &LightStand, hex: &str) {
    let settings = std::collections::HashMap::new();
    let io = runner::HnsIo {
        node: &stand.spv,
        settings: &settings,
        network: NET,
    };
    assert!(
        runner::send_hns(&io, hex).await.unwrap(),
        "handed to the SPV node"
    );
}

/// Ticket "A Seller in light mode completes a trade": the Seller makes an
/// offer and runs on the SPV node (its light client); the Buyer takes it on
/// the full node. The Seller's job watches the lock address when it answers
/// the take, funds the lock through the SPV node, reads the Buyer's claim
/// from the light wallet once mined and claims the BTC.
#[tokio::test]
async fn live_a_light_mode_seller_and_a_full_node_buyer_complete_a_trade() {
    let Some(stand) = light_stand().await else {
        eprintln!(
            "skip live_a_light_mode_seller: set HNS_IT_LIGHT_URL (scripts/regtest.sh start-light)"
        );
        return;
    };
    let c = rusqlite::Connection::open_in_memory().unwrap();
    crate::db::migrations::run(&c).unwrap();
    let (bm, sm) = (fx::buyer_master(), fx::seller_master());
    enable_exchange(&c, FULL_BUYER, &bm);
    enable_exchange(&c, LIGHT_SELLER, &sm);
    let fake = FakeBtc::new(unix_now() as u32);
    let srcs: Vec<Box<dyn BtcSource>> = vec![Box::new(fake.clone())];
    let (relay, watch) = (FakeRelay::default(), FakeRelay::default());
    let p = Policy::for_network(NET);

    // The Seller's offer, published by its job.
    let offer_key = relay_msg::new_relay_key();
    let offer = Offer {
        version: 1,
        network: NET.as_str().into(),
        side: Side::Sell,
        price_msat_per_hns: 20_000,
        min_hns: 100_000_000,
        max_hns: 10_000_000_000,
        maker_relay_pubkey: relay_msg::relay_pubkey_hex(&offer_key),
        created_at: unix_now(),
        expires_at: unix_now() + 86_400,
        nonce: relay_msg::random_hex16(),
    }
    .sign(&offer_key)
    .unwrap();
    store::insert_offer(
        &c,
        LIGHT_SELLER,
        &store::OwnOffer {
            id: offer.offer.id(),
            network: NET.as_str().into(),
            side: Side::Sell,
            signed: offer.clone(),
            relay_key: offer_key,
            live: true,
            last_published_at: None,
            last_error: None,
            total_hns: None,
        },
        unix_now(),
    )
    .unwrap();

    // The Buyer takes 1000 HNS (as `exchange_take_offer` does).
    let amount = 1_000_000_000u64;
    let acct = store::account(&c, FULL_BUYER).unwrap().unwrap();
    let index = store::take_trade_indexes(&c, FULL_BUYER, 1).unwrap();
    let (hpk, bpk) = keys::trade_pubkeys(&acct.swap_xpub, index).unwrap();
    let nonce = keys::new_secret_nonce();
    let req = TakeRequest {
        hns_amount: amount,
        hns_pubkey: hex::encode(hpk),
        btc_pubkey: hex::encode(bpk),
        hash: Some(hex::encode(
            keys::trade_keys(&bm, NET, 0, index).unwrap().hash(&nonce),
        )),
        start: unix_now(),
    };
    let taker_key = relay_msg::new_relay_key();
    let trade_id = relay_msg::random_hex16();
    store::insert_trade(
        &c,
        &Trade {
            profile_id: FULL_BUYER.into(),
            trade_id: trade_id.clone(),
            network: NET.as_str().into(),
            role: Role::Buyer,
            maker: false,
            offer: offer.clone(),
            trade_index: index,
            relay_key: taker_key,
            counterparty_key: Some(offer.offer.maker_relay_pubkey.clone()),
            hns_amount: amount,
            btc_sats: 20_000,
            price_msat: 20_000,
            terms: None,
            holdings: None,
            status: None,
            declined: None,
            last_error: None,
            watchtower: "none".into(),
            hns_lock: None,
            request: Some(req.clone()),
            secret_nonce: Some(nonce),
            terminal_at: None,
            finished: false,
            version: 0,
            created_at: unix_now(),
            updated_at: unix_now(),
        },
    )
    .unwrap();
    let msg = |from: &secp256k1::SecretKey, to: String, body: Body| {
        Message {
            version: 1,
            network: NET.as_str().into(),
            offer_id: offer.offer.id(),
            trade_id: trade_id.clone(),
            from: relay_msg::relay_pubkey_hex(from),
            to,
            sent_at: unix_now(),
            body,
        }
        .sign(from)
        .unwrap()
    };
    relay
        .send(
            &msg(
                &taker_key,
                offer.offer.maker_relay_pubkey.clone(),
                Body::Take(req),
            ),
            &taker_key,
        )
        .await
        .unwrap();

    // The light Seller answers: its lock address is watched with the terms.
    tick_as(
        &c,
        LIGHT_SELLER,
        &stand.spv,
        &srcs,
        &relay,
        &watch,
        unix_now(),
    )
    .await;
    let st = the_trade(&c, LIGHT_SELLER);
    let terms = st.terms.clone().expect("the Seller kept its terms");
    let lock_addr = hns_htlc::lock_address(NET, &terms.hns_params().unwrap()).unwrap();
    assert!(stand.wallet.watches(&lock_addr).await.unwrap());
    assert!(store::light_marks(&c, LIGHT_SELLER, &st.trade_id)
        .unwrap()
        .watched_at
        .is_some());
    tick_as(
        &c,
        FULL_BUYER,
        &stand.full,
        &srcs,
        &relay,
        &watch,
        unix_now(),
    )
    .await;
    let bt = the_trade(&c, FULL_BUYER);
    assert_eq!(bt.terms.as_ref().map(|t| t.id()), Some(terms.id()));

    // The Buyer's Commit and BTC lock (as `exchange_commit` does).
    fake.fund(
        &btc_account::address_at(&acct.btc_xpub, NET, 0, 0).unwrap(),
        1_000_000,
    );
    let coins = btc_wallet::coins(srcs[0].as_ref(), &acct, NET)
        .await
        .unwrap();
    let buyer_hns_to = addr(&key("light trade buyer payout"));
    let bc = commit::buyer_commit(&commit::BuyerCommitInput {
        master: &bm,
        account: 0,
        trade_index: bt.trade_index,
        secret_nonce: &nonce,
        terms: &terms,
        policy: &p,
        btc_coins: &coins,
        btc_change_to: &btc_account::address_at(&acct.btc_xpub, NET, 1, 0).unwrap(),
        btc_refund_to: &btc_account::address_at(&acct.btc_xpub, NET, 0, 1).unwrap(),
        btc_rate: 1,
        hns_rate: 1,
        hns_to: &buyer_hns_to,
    })
    .unwrap();
    let mut bt = bt;
    bt.holdings = Some(bc.holdings.clone());
    assert!(store::commit_trade(&c, &mut bt, unix_now()).unwrap());
    runner::send_btc(&srcs, &btc_htlc::encode_tx(&bc.funding))
        .await
        .unwrap();
    relay
        .send(
            &msg(
                &taker_key,
                terms.seller_relay_pubkey.clone(),
                Body::BtcLocked(LockAnnouncement {
                    terms_id: terms.id(),
                    txid: bc.btc_lock.txid.clone(),
                    vout: bc.btc_lock.vout,
                }),
            ),
            &taker_key,
        )
        .await
        .unwrap();
    fake.mine(1);
    tick_as(
        &c,
        LIGHT_SELLER,
        &stand.spv,
        &srcs,
        &relay,
        &watch,
        unix_now(),
    )
    .await;
    let st = the_trade(&c, LIGHT_SELLER);
    assert!(
        matches!(st.status, Some(Status::AwaitingSellerCommit { .. })),
        "{:?}",
        st.status
    );

    // The Seller's Commit: the lock goes out through the SPV node.
    let sacct = store::account(&c, LIGHT_SELLER).unwrap().unwrap();
    let seller_btc_to = btc_account::address_at(&sacct.btc_xpub, NET, 0, 0).unwrap();
    let btc_lock = st
        .holdings
        .as_ref()
        .unwrap()
        .btc_lock
        .clone()
        .expect("announced");
    let (funding, sc) = sellers_commit(&stand, &terms, &btc_lock, &seller_btc_to).await;
    let mut st = st;
    st.holdings = Some(sc.holdings.clone());
    st.hns_lock = Some((sc.hns_lock.txid.clone(), sc.hns_lock.vout));
    assert!(store::commit_trade(&c, &mut st, unix_now()).unwrap());
    send_through_spv(&stand, &funding.to_hex()).await;
    relayed(&stand.full, &funding.txid()).await;
    stand.mine(1).await;

    // The Buyer reveals on its full node; the Seller reads the claim from its
    // light wallet once it is mined, and claims the BTC.
    tick_as(
        &c,
        FULL_BUYER,
        &stand.full,
        &srcs,
        &relay,
        &watch,
        unix_now(),
    )
    .await;
    assert_eq!(the_trade(&c, FULL_BUYER).status, Some(Status::Revealing));
    stand.mine(1).await;
    tick_as(
        &c,
        LIGHT_SELLER,
        &stand.spv,
        &srcs,
        &relay,
        &watch,
        unix_now(),
    )
    .await;
    let st = the_trade(&c, LIGHT_SELLER);
    assert!(
        matches!(st.status, Some(Status::Claiming { .. })),
        "{:?} {:?}",
        st.status,
        st.last_error
    );
    let lock_op = bitcoin::OutPoint {
        txid: btc_htlc::parse_txid(&bc.btc_lock.txid).unwrap(),
        vout: bc.btc_lock.vout,
    };
    let claim = fake
        .spender_of(&lock_op)
        .expect("the light Seller claimed the BTC");
    assert_eq!(claim.output[0].script_pubkey, seller_btc_to.script_pubkey());
    fake.mine(1);
    tick_as(
        &c,
        FULL_BUYER,
        &stand.full,
        &srcs,
        &relay,
        &watch,
        unix_now(),
    )
    .await;
    tick_as(
        &c,
        LIGHT_SELLER,
        &stand.spv,
        &srcs,
        &relay,
        &watch,
        unix_now(),
    )
    .await;
    assert_eq!(the_trade(&c, FULL_BUYER).status, Some(Status::Completed));
    assert_eq!(the_trade(&c, LIGHT_SELLER).status, Some(Status::Completed));
    // The light Seller's node never had to reread for this trade.
    assert!(store::light_marks(&c, LIGHT_SELLER, &st.trade_id)
        .unwrap()
        .reread_at
        .is_none());
}

/// The terms of a trade that started at `start` between the fixture's
/// wallets (trade index 0 on both).
fn terms_started_at(start: u64) -> Terms {
    terms_started_with(start, &keys::new_secret_nonce())
}

/// [`terms_started_at`] with the Buyer's hash from `nonce`, so the Buyer's
/// Commit can be signed for them.
fn terms_started_with(start: u64, nonce: &[u8; 32]) -> Terms {
    let b = keys::trade_keys(&fx::buyer_master(), NET, 0, 0).unwrap();
    let s = keys::trade_keys(&fx::seller_master(), NET, 0, 0).unwrap();
    let pk = |k: &secp256k1::SecretKey| {
        secp256k1::PublicKey::from_secret_key(&secp256k1::Secp256k1::new(), k).serialize()
    };
    Terms::from_draft(
        &TermsDraft {
            network: NET.as_str(),
            offer_id: &relay_msg::random_hex16(),
            trade_id: &relay_msg::random_hex16(),
            hns_amount: 700_000_000,
            price_msat_per_hns: fx::PRICE,
            hash: b.hash(nonce),
            seller_hns_refund_pubkey: s.hns_pubkey,
            buyer_hns_claim_pubkey: b.hns_pubkey,
            buyer_btc_refund_pubkey: b.btc_pubkey,
            seller_btc_claim_pubkey: s.btc_pubkey,
            seller_relay_pubkey: pk(&relay_msg::new_relay_key()),
            buyer_relay_pubkey: pk(&relay_msg::new_relay_key()),
            start,
        },
        &Policy::for_network(NET),
    )
    .unwrap()
}

/// The Seller's refund path in light mode, after a switch to light mode in
/// mid-trade: the lock was mined before the light wallet followed its
/// address, so the first step adds it late and the node rereads from below
/// the trade start (R4); the refund then goes out through the SPV node once
/// its time is open, and the trade ends refunded.
#[tokio::test]
async fn live_a_light_mode_sellers_lock_watched_late_is_found_and_refunded() {
    let Some(stand) = light_stand().await else {
        eprintln!("skip live_a_light_mode_sellers_lock: set HNS_IT_LIGHT_URL (scripts/regtest.sh start-light)");
        return;
    };
    let c = rusqlite::Connection::open_in_memory().unwrap();
    crate::db::migrations::run(&c).unwrap();
    let sm = fx::seller_master();
    enable_exchange(&c, LIGHT_SELLER, &sm);
    // Two hours ago: the HNS refund (an hour after the start on regtest) is
    // open on a chain whose blocks are mined now.
    let start = unix_now() - 2 * 3_600;
    let terms = terms_started_at(start);
    let sacct = store::account(&c, LIGHT_SELLER).unwrap().unwrap();
    let seller_btc_to = btc_account::address_at(&sacct.btc_xpub, NET, 0, 0).unwrap();
    let btc_lock = LockRef {
        txid: "11".repeat(32),
        vout: 0,
    };
    let (funding, sc) = sellers_commit(&stand, &terms, &btc_lock, &seller_btc_to).await;

    // The lock is mined while this wallet does not follow its address.
    send_through_spv(&stand, &funding.to_hex()).await;
    relayed(&stand.full, &funding.txid()).await;
    stand.mine(1).await;

    let offer_key = relay_msg::new_relay_key();
    let offer = Offer {
        version: 1,
        network: NET.as_str().into(),
        side: Side::Sell,
        price_msat_per_hns: fx::PRICE,
        min_hns: 100_000_000,
        max_hns: 10_000_000_000,
        maker_relay_pubkey: relay_msg::relay_pubkey_hex(&offer_key),
        created_at: start,
        expires_at: start + 86_400,
        nonce: relay_msg::random_hex16(),
    }
    .sign(&offer_key)
    .unwrap();
    let mut t = Trade {
        profile_id: LIGHT_SELLER.into(),
        trade_id: terms.trade_id.clone(),
        network: NET.as_str().into(),
        role: Role::Seller,
        maker: true,
        offer,
        trade_index: 0,
        relay_key: offer_key,
        counterparty_key: None,
        hns_amount: terms.hns_amount,
        btc_sats: terms.btc_amount,
        price_msat: terms.price_msat_per_hns,
        terms: Some(terms.clone()),
        holdings: Some(job::uncommitted(Role::Seller, &terms)),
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
        created_at: start,
        updated_at: start,
    };
    store::insert_trade(&c, &t).unwrap();
    let mut t2 = store::trade(&c, LIGHT_SELLER, &t.trade_id)
        .unwrap()
        .unwrap();
    // `insert_trade` stores what a trade has at its start; its terms come
    // with the first write after it.
    t2.terms = Some(terms.clone());
    t2.holdings = Some(sc.holdings.clone());
    t2.hns_lock = Some((sc.hns_lock.txid.clone(), sc.hns_lock.vout));
    assert!(store::commit_trade(&c, &mut t2, unix_now()).unwrap());
    t = t2;

    let fake = FakeBtc::new(unix_now() as u32);
    let srcs: Vec<Box<dyn BtcSource>> = vec![Box::new(fake.clone())];
    let (relay, watch) = (FakeRelay::default(), FakeRelay::default());
    let terms_view = terms.clone();
    assert!(
        hns_observe::observe(&stand.spv, &terms_view, None, false)
            .await
            .is_err(),
        "the address is not watched yet"
    );

    // The first step adds the address late and asks for the reread.
    tick_as(
        &c,
        LIGHT_SELLER,
        &stand.spv,
        &srcs,
        &relay,
        &watch,
        unix_now(),
    )
    .await;
    let marks = store::light_marks(&c, LIGHT_SELLER, &t.trade_id).unwrap();
    assert!(
        marks.watched_at.is_some() && marks.reread_at.is_some(),
        "{marks:?}"
    );
    wait_for("the reread to bring the lock", || async {
        matches!(
            hns_observe::observe(&stand.spv, &terms_view, None, false).await,
            Ok(seen) if seen.lock.is_some()
        )
    })
    .await;
    stand.settle().await;
    // Back from the reread, the light-mode rule finds the node ready again:
    // its tip is past the one recorded when the step asked, and its wallets
    // have read up to it (real `getblockchaininfo` and `getwalletinfo`).
    let mut settings = crate::db::queries::get_settings(&c).unwrap();
    assert!(settings.contains_key(&crate::exchange_io::light::reread_tip_key(NET)));
    settings.insert("exchange_light_mode".into(), "true".into());
    settings.insert(
        crate::noncustodial::spv_wallet::light_rescanned_key(LIGHT_SELLER),
        "1".into(),
    );
    assert_eq!(
        crate::exchange_io::light::ready(&stand.spv, &settings, LIGHT_SELLER, NET, unix_now())
            .await,
        None
    );

    // The refund time is open: the refund goes out through the SPV node.
    tick_as(
        &c,
        LIGHT_SELLER,
        &stand.spv,
        &srcs,
        &relay,
        &watch,
        unix_now(),
    )
    .await;
    let st = store::trade(&c, LIGHT_SELLER, &t.trade_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        st.status,
        Some(Status::Refunding {
            chain: crate::noncustodial::exchange::engine::Chain::Hns
        }),
        "{:?}",
        st.last_error
    );
    assert!(st.last_error.is_none(), "{:?}", st.last_error);
    let refund_hex = sc.holdings.hns_refund_hex.clone().unwrap();
    let refund =
        crate::noncustodial::tx::Transaction::decode(&hex::decode(&refund_hex).unwrap()).unwrap();
    relayed(&stand.full, &refund.txid()).await;
    stand.mine(1).await;
    tick_as(
        &c,
        LIGHT_SELLER,
        &stand.spv,
        &srcs,
        &relay,
        &watch,
        unix_now(),
    )
    .await;
    let st = store::trade(&c, LIGHT_SELLER, &t.trade_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        st.status,
        Some(Status::Refunded {
            chain: crate::noncustodial::exchange::engine::Chain::Hns
        })
    );
    // One reread for this trade, whatever the later steps found.
    assert_eq!(
        store::light_marks(&c, LIGHT_SELLER, &t.trade_id)
            .unwrap()
            .reread_at,
        marks.reread_at
    );
}

// ------------------------------------------------------------ explorer agreement

use crate::exchange_io::light::LockExplorer;
use crate::providers::hnsfans::HnsFansClient;

const LIGHT_BUYER: &str = "light-buyer";
const FULL_SELLER: &str = "full-seller";

/// An explorer stand-in for regtest, which has none: for `txid` it answers
/// what the full node's `GET /tx/<txid>` says (hsd's
/// `block` and `height`, the fields the explorer passes on), or `block` in
/// place of the node's block hash when one is given.
async fn explorer_stand_in(
    server: &mut mockito::Server,
    full_url: &str,
    key: &str,
    txid: &str,
    block: Option<&str>,
) -> mockito::Mock {
    let mut tx: serde_json::Value = reqwest::Client::new()
        .get(format!("{full_url}/tx/{txid}"))
        .basic_auth("x", Some(key))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        tx["block"].is_string(),
        "the full node has the lock in a block: {tx}"
    );
    if let Some(b) = block {
        tx["block"] = b.into();
    }
    server
        .mock("GET", format!("/txs/{txid}").as_str())
        .with_body(tx.to_string())
        .create_async()
        .await
}

/// The explorer stand-in's health probe: it answers.
async fn explorer_answers(server: &mut mockito::Server) -> mockito::Mock {
    server
        .mock("GET", "/txs?limit=1")
        .with_body(r#"{"result":[]}"#)
        .create_async()
        .await
}

async fn tick_light_buyer(
    c: &rusqlite::Connection,
    stand: &LightStand,
    explorer: &HnsFansClient,
    srcs: &[Box<dyn BtcSource>],
    relay: &FakeRelay,
    watch: &FakeRelay,
) -> job::TickReport {
    let r = job::tick_with(
        &Ctx {
            conn: c,
            profile_id: LIGHT_BUYER,
            network: NET,
            policy: Policy::for_network(NET),
            node: Some(&stand.spv),
            sources: srcs,
            relay: Some(relay as &dyn MeetingPoint),
            watchtower: Some(watch as &dyn Watchtower),
            now: unix_now(),
        },
        Some(explorer as &dyn LockExplorer),
    )
    .await;
    for e in &r.errors {
        eprintln!("{LIGHT_BUYER}: {e}");
    }
    r
}

/// Ticket "A Buyer in light mode completes a trade": the Buyer's job runs on
/// the SPV node, the Seller's on the full node. The Buyer reveals only once
/// the explorer stand-in names, for the Seller's lock, the block and height
/// its light wallet has; then both are paid.
#[tokio::test]
async fn live_a_light_mode_buyer_reveals_only_with_explorer_agreement() {
    let Some(stand) = light_stand().await else {
        eprintln!(
            "skip live_a_light_mode_buyer: set HNS_IT_LIGHT_URL (scripts/regtest.sh start-light)"
        );
        return;
    };
    let c = rusqlite::Connection::open_in_memory().unwrap();
    crate::db::migrations::run(&c).unwrap();
    let (bm, sm) = (fx::buyer_master(), fx::seller_master());
    enable_exchange(&c, LIGHT_BUYER, &bm);
    enable_exchange(&c, FULL_SELLER, &sm);
    let fake = FakeBtc::new(unix_now() as u32);
    let srcs: Vec<Box<dyn BtcSource>> = vec![Box::new(fake.clone())];
    let (relay, watch) = (FakeRelay::default(), FakeRelay::default());
    let p = Policy::for_network(NET);
    let mut server = mockito::Server::new_async().await;
    let explorer = HnsFansClient::new(&server.url());

    // The full-node Seller's offer; the light Buyer takes it.
    let offer_key = relay_msg::new_relay_key();
    let offer = Offer {
        version: 1,
        network: NET.as_str().into(),
        side: Side::Sell,
        price_msat_per_hns: 20_000,
        min_hns: 100_000_000,
        max_hns: 10_000_000_000,
        maker_relay_pubkey: relay_msg::relay_pubkey_hex(&offer_key),
        created_at: unix_now(),
        expires_at: unix_now() + 86_400,
        nonce: relay_msg::random_hex16(),
    }
    .sign(&offer_key)
    .unwrap();
    store::insert_offer(
        &c,
        FULL_SELLER,
        &store::OwnOffer {
            id: offer.offer.id(),
            network: NET.as_str().into(),
            side: Side::Sell,
            signed: offer.clone(),
            relay_key: offer_key,
            live: true,
            last_published_at: None,
            last_error: None,
            total_hns: None,
        },
        unix_now(),
    )
    .unwrap();
    let amount = 1_000_000_000u64;
    let acct = store::account(&c, LIGHT_BUYER).unwrap().unwrap();
    let index = store::take_trade_indexes(&c, LIGHT_BUYER, 1).unwrap();
    let (hpk, bpk) = keys::trade_pubkeys(&acct.swap_xpub, index).unwrap();
    let nonce = keys::new_secret_nonce();
    let req = TakeRequest {
        hns_amount: amount,
        hns_pubkey: hex::encode(hpk),
        btc_pubkey: hex::encode(bpk),
        hash: Some(hex::encode(
            keys::trade_keys(&bm, NET, 0, index).unwrap().hash(&nonce),
        )),
        start: unix_now(),
    };
    let taker_key = relay_msg::new_relay_key();
    let trade_id = relay_msg::random_hex16();
    store::insert_trade(
        &c,
        &Trade {
            profile_id: LIGHT_BUYER.into(),
            trade_id: trade_id.clone(),
            network: NET.as_str().into(),
            role: Role::Buyer,
            maker: false,
            offer: offer.clone(),
            trade_index: index,
            relay_key: taker_key,
            counterparty_key: Some(offer.offer.maker_relay_pubkey.clone()),
            hns_amount: amount,
            btc_sats: 20_000,
            price_msat: 20_000,
            terms: None,
            holdings: None,
            status: None,
            declined: None,
            last_error: None,
            watchtower: "none".into(),
            hns_lock: None,
            request: Some(req.clone()),
            secret_nonce: Some(nonce),
            terminal_at: None,
            finished: false,
            version: 0,
            created_at: unix_now(),
            updated_at: unix_now(),
        },
    )
    .unwrap();
    let msg = |from: &secp256k1::SecretKey, to: String, body: Body| {
        Message {
            version: 1,
            network: NET.as_str().into(),
            offer_id: offer.offer.id(),
            trade_id: trade_id.clone(),
            from: relay_msg::relay_pubkey_hex(from),
            to,
            sent_at: unix_now(),
            body,
        }
        .sign(from)
        .unwrap()
    };
    relay
        .send(
            &msg(
                &taker_key,
                offer.offer.maker_relay_pubkey.clone(),
                Body::Take(req),
            ),
            &taker_key,
        )
        .await
        .unwrap();
    tick_as(
        &c,
        FULL_SELLER,
        &stand.full,
        &srcs,
        &relay,
        &watch,
        unix_now(),
    )
    .await;
    tick_light_buyer(&c, &stand, &explorer, &srcs, &relay, &watch).await;
    let bt = the_trade(&c, LIGHT_BUYER);
    let terms = bt.terms.clone().expect("the light Buyer kept the terms");
    let lock_addr = hns_htlc::lock_address(NET, &terms.hns_params().unwrap()).unwrap();
    assert!(
        stand.wallet.watches(&lock_addr).await.unwrap(),
        "watched with the terms"
    );

    // The Buyer's Commit gate passes against real hsd and the stand-in.
    let _answers = explorer_answers(&mut server).await;
    assert_eq!(
        crate::exchange_io::light::ready_to_commit(
            &stand.spv,
            Some(&explorer),
            Role::Buyer,
            &terms
        )
        .await,
        None
    );
    fake.fund(
        &btc_account::address_at(&acct.btc_xpub, NET, 0, 0).unwrap(),
        1_000_000,
    );
    let coins = btc_wallet::coins(srcs[0].as_ref(), &acct, NET)
        .await
        .unwrap();
    let bc = commit::buyer_commit(&commit::BuyerCommitInput {
        master: &bm,
        account: 0,
        trade_index: bt.trade_index,
        secret_nonce: &nonce,
        terms: &terms,
        policy: &p,
        btc_coins: &coins,
        btc_change_to: &btc_account::address_at(&acct.btc_xpub, NET, 1, 0).unwrap(),
        btc_refund_to: &btc_account::address_at(&acct.btc_xpub, NET, 0, 1).unwrap(),
        btc_rate: 1,
        hns_rate: 1,
        hns_to: &addr(&key("light buyer payout")),
    })
    .unwrap();
    let mut bt = bt;
    bt.holdings = Some(bc.holdings.clone());
    assert!(store::commit_trade(&c, &mut bt, unix_now()).unwrap());
    runner::send_btc(&srcs, &btc_htlc::encode_tx(&bc.funding))
        .await
        .unwrap();
    relay
        .send(
            &msg(
                &taker_key,
                terms.seller_relay_pubkey.clone(),
                Body::BtcLocked(LockAnnouncement {
                    terms_id: terms.id(),
                    txid: bc.btc_lock.txid.clone(),
                    vout: bc.btc_lock.vout,
                }),
            ),
            &taker_key,
        )
        .await
        .unwrap();
    fake.mine(1);
    tick_as(
        &c,
        FULL_SELLER,
        &stand.full,
        &srcs,
        &relay,
        &watch,
        unix_now(),
    )
    .await;
    let st = the_trade(&c, FULL_SELLER);
    assert!(
        matches!(st.status, Some(Status::AwaitingSellerCommit { .. })),
        "{:?}",
        st.status
    );

    // The full-node Seller locks through its node.
    let sacct = store::account(&c, FULL_SELLER).unwrap().unwrap();
    let seller_btc_to = btc_account::address_at(&sacct.btc_xpub, NET, 0, 0).unwrap();
    let btc_lock = st.holdings.as_ref().unwrap().btc_lock.clone().unwrap();
    let (funding, sc) = sellers_commit(&stand, &terms, &btc_lock, &seller_btc_to).await;
    let mut st = st;
    st.holdings = Some(sc.holdings.clone());
    st.hns_lock = Some((sc.hns_lock.txid.clone(), sc.hns_lock.vout));
    assert!(store::commit_trade(&c, &mut st, unix_now()).unwrap());
    assert_eq!(send(&stand.full, &funding).await, Taken::Yes);
    stand.mine(1).await;

    // The explorer does not know the lock yet (its 404): no reveal.
    let unknown = server
        .mock("GET", format!("/txs/{}", funding.txid()).as_str())
        .with_status(404)
        .with_body(r#"{"error":"Not found"}"#)
        .create_async()
        .await;
    let r = tick_light_buyer(&c, &stand, &explorer, &srcs, &relay, &watch).await;
    let bt = the_trade(&c, LIGHT_BUYER);
    assert!(
        bt.holdings.as_ref().unwrap().sent.hns_claim_at.is_none(),
        "{:?}",
        r.errors
    );
    assert!(
        bt.last_error
            .as_deref()
            .unwrap_or("")
            .contains("explorer does not confirm"),
        "{:?}",
        bt.last_error
    );

    unknown.remove_async().await;
    // It names another block: still no reveal, though nothing else stops one.
    let other = explorer_stand_in(
        &mut server,
        &stand.full_url(),
        &stand.key,
        &funding.txid(),
        Some(&"ab".repeat(32)),
    )
    .await;
    tick_light_buyer(&c, &stand, &explorer, &srcs, &relay, &watch).await;
    let bt = the_trade(&c, LIGHT_BUYER);
    assert!(bt.holdings.as_ref().unwrap().sent.hns_claim_at.is_none());
    assert!(
        matches!(
            bt.status,
            Some(Status::AwaitingHnsLock {
                confirmations: 0,
                ..
            })
        ),
        "{:?}",
        bt.status
    );
    other.remove_async().await;

    // It names the node's block: the Buyer reveals through the SPV node.
    explorer_stand_in(
        &mut server,
        &stand.full_url(),
        &stand.key,
        &funding.txid(),
        None,
    )
    .await;
    tick_light_buyer(&c, &stand, &explorer, &srcs, &relay, &watch).await;
    let bt = the_trade(&c, LIGHT_BUYER);
    assert_eq!(bt.status, Some(Status::Revealing), "{:?}", bt.last_error);
    wait_for("the full node to receive the Buyer's claim", || async {
        hns_observe::observe(&stand.full, &terms, None, false)
            .await
            .is_ok_and(|s| s.revealed.is_some())
    })
    .await;
    stand.mine(1).await;
    tick_as(
        &c,
        FULL_SELLER,
        &stand.full,
        &srcs,
        &relay,
        &watch,
        unix_now(),
    )
    .await;
    let st = the_trade(&c, FULL_SELLER);
    assert!(
        matches!(st.status, Some(Status::Claiming { .. })),
        "{:?}",
        st.status
    );
    fake.mine(1);
    tick_light_buyer(&c, &stand, &explorer, &srcs, &relay, &watch).await;
    tick_as(
        &c,
        FULL_SELLER,
        &stand.full,
        &srcs,
        &relay,
        &watch,
        unix_now(),
    )
    .await;
    assert_eq!(the_trade(&c, LIGHT_BUYER).status, Some(Status::Completed));
    assert_eq!(the_trade(&c, FULL_SELLER).status, Some(Status::Completed));
}

/// A light Buyer without the explorer's agreement by the reveal deadline (the
/// explorer names another block for the Seller's lock): the trade ends in
/// refunds on both chains, and the secret never leaves. The trade started
/// three hours ago, so here the deadline forbids a reveal too; that the
/// explorer alone stops one is the other live Buyer test's middle part.
#[tokio::test]
async fn live_a_light_mode_buyer_without_agreement_by_the_deadline_refunds() {
    let Some(stand) = light_stand().await else {
        eprintln!("skip live_a_light_mode_buyer_without: set HNS_IT_LIGHT_URL (scripts/regtest.sh start-light)");
        return;
    };
    let c = rusqlite::Connection::open_in_memory().unwrap();
    crate::db::migrations::run(&c).unwrap();
    let (bm, sm) = (fx::buyer_master(), fx::seller_master());
    enable_exchange(&c, LIGHT_BUYER, &bm);
    enable_exchange(&c, FULL_SELLER, &sm);
    let p = Policy::for_network(NET);
    // Three hours ago: the reveal deadline, the HNS refund and the BTC
    // refund are all behind a chain whose blocks are mined now.
    let start = unix_now() - 3 * 3_600;
    let nonce = keys::new_secret_nonce();
    let terms = terms_started_with(start, &nonce);
    let fake = FakeBtc::new(unix_now() as u32);
    let srcs: Vec<Box<dyn BtcSource>> = vec![Box::new(fake.clone())];
    let (relay, watch) = (FakeRelay::default(), FakeRelay::default());
    let mut server = mockito::Server::new_async().await;
    let _answers = explorer_answers(&mut server).await;
    let explorer = HnsFansClient::new(&server.url());

    // The light Buyer follows the lock address from the start.
    let lock_addr = hns_htlc::lock_address(NET, &terms.hns_params().unwrap()).unwrap();
    assert!(stand.wallet.watch_address(&lock_addr).await.unwrap());
    tokio::time::sleep(LIGHT_FILTER_SETTLE).await;

    let bacct = store::account(&c, LIGHT_BUYER).unwrap().unwrap();
    fake.fund(
        &btc_account::address_at(&bacct.btc_xpub, NET, 0, 0).unwrap(),
        1_000_000,
    );
    let coins = btc_wallet::coins(srcs[0].as_ref(), &bacct, NET)
        .await
        .unwrap();
    let bc = commit::buyer_commit(&commit::BuyerCommitInput {
        master: &bm,
        account: 0,
        trade_index: 0,
        secret_nonce: &nonce,
        terms: &terms,
        policy: &p,
        btc_coins: &coins,
        btc_change_to: &btc_account::address_at(&bacct.btc_xpub, NET, 1, 0).unwrap(),
        btc_refund_to: &btc_account::address_at(&bacct.btc_xpub, NET, 0, 1).unwrap(),
        btc_rate: 1,
        hns_rate: 1,
        hns_to: &addr(&key("light buyer payout 2")),
    })
    .unwrap();
    runner::send_btc(&srcs, &btc_htlc::encode_tx(&bc.funding))
        .await
        .unwrap();
    fake.mine(1);
    let sacct = store::account(&c, FULL_SELLER).unwrap().unwrap();
    let seller_btc_to = btc_account::address_at(&sacct.btc_xpub, NET, 0, 0).unwrap();
    let (funding, sc) = sellers_commit(&stand, &terms, &bc.btc_lock, &seller_btc_to).await;
    assert_eq!(send(&stand.full, &funding).await, Taken::Yes);
    stand.mine(1).await;

    // Both trades, committed, as their Commits store them.
    let offer_key = relay_msg::new_relay_key();
    let offer = Offer {
        version: 1,
        network: NET.as_str().into(),
        side: Side::Sell,
        price_msat_per_hns: fx::PRICE,
        min_hns: 100_000_000,
        max_hns: 10_000_000_000,
        maker_relay_pubkey: relay_msg::relay_pubkey_hex(&offer_key),
        created_at: start,
        expires_at: start + 86_400,
        nonce: relay_msg::random_hex16(),
    }
    .sign(&offer_key)
    .unwrap();
    for (profile, role, holdings, lock) in [
        (LIGHT_BUYER, Role::Buyer, bc.holdings.clone(), None),
        (
            FULL_SELLER,
            Role::Seller,
            sc.holdings.clone(),
            Some((sc.hns_lock.txid.clone(), sc.hns_lock.vout)),
        ),
    ] {
        let t = Trade {
            profile_id: profile.into(),
            trade_id: terms.trade_id.clone(),
            network: NET.as_str().into(),
            role,
            maker: role == Role::Seller,
            offer: offer.clone(),
            trade_index: 0,
            relay_key: relay_msg::new_relay_key(),
            counterparty_key: None,
            hns_amount: terms.hns_amount,
            btc_sats: terms.btc_amount,
            price_msat: terms.price_msat_per_hns,
            terms: None,
            holdings: None,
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
            created_at: start,
            updated_at: start,
        };
        store::insert_trade(&c, &t).unwrap();
        let mut t = store::trade(&c, profile, &terms.trade_id).unwrap().unwrap();
        t.terms = Some(terms.clone());
        t.holdings = Some(holdings);
        t.hns_lock = lock;
        assert!(store::commit_trade(&c, &mut t, unix_now()).unwrap());
    }
    store::mark_light_watched(&c, LIGHT_BUYER, &terms.trade_id, start).unwrap();

    // The explorer names another block for the Seller's lock.
    explorer_stand_in(
        &mut server,
        &stand.full_url(),
        &stand.key,
        &funding.txid(),
        Some(&"ab".repeat(32)),
    )
    .await;
    tick_light_buyer(&c, &stand, &explorer, &srcs, &relay, &watch).await;
    let bt = store::trade(&c, LIGHT_BUYER, &terms.trade_id)
        .unwrap()
        .unwrap();
    assert!(
        bt.holdings.as_ref().unwrap().sent.hns_claim_at.is_none(),
        "revealed without agreement"
    );
    assert_eq!(
        bt.status,
        Some(Status::Refunding {
            chain: crate::noncustodial::exchange::engine::Chain::Btc
        }),
        "{:?}",
        bt.last_error
    );
    tick_as(
        &c,
        FULL_SELLER,
        &stand.full,
        &srcs,
        &relay,
        &watch,
        unix_now(),
    )
    .await;
    fake.mine(1);
    stand.mine(1).await;
    tick_light_buyer(&c, &stand, &explorer, &srcs, &relay, &watch).await;
    tick_as(
        &c,
        FULL_SELLER,
        &stand.full,
        &srcs,
        &relay,
        &watch,
        unix_now(),
    )
    .await;
    let refunded = |chain| Some(Status::Refunded { chain });
    use crate::noncustodial::exchange::engine::Chain;
    assert_eq!(
        store::trade(&c, LIGHT_BUYER, &terms.trade_id)
            .unwrap()
            .unwrap()
            .status,
        refunded(Chain::Btc)
    );
    assert_eq!(
        store::trade(&c, FULL_SELLER, &terms.trade_id)
            .unwrap()
            .unwrap()
            .status,
        refunded(Chain::Hns)
    );
    // Not one claim of the lock anywhere: the secret never left.
    let seen = hns_observe::observe(&stand.full, &terms, None, false)
        .await
        .unwrap();
    assert!(seen.revealed.is_none());
}

/// R8 against real hsd: the Seller announced a lock that the light wallet
/// missed (its address was watched only after the lock was mined) and the
/// explorer stand-in shows two blocks deep, paying the lock address: the
/// light Buyer's step asks the node to reread, and the lock appears.
#[tokio::test]
async fn live_an_announced_lock_the_light_wallet_missed_is_reread_for() {
    let Some(stand) = light_stand().await else {
        eprintln!(
            "skip live_an_announced_lock: set HNS_IT_LIGHT_URL (scripts/regtest.sh start-light)"
        );
        return;
    };
    let c = rusqlite::Connection::open_in_memory().unwrap();
    crate::db::migrations::run(&c).unwrap();
    let bm = fx::buyer_master();
    enable_exchange(&c, LIGHT_BUYER, &bm);
    let p = Policy::for_network(NET);
    let nonce = keys::new_secret_nonce();
    let terms = terms_started_with(unix_now(), &nonce);
    let fake = FakeBtc::new(unix_now() as u32);
    let srcs: Vec<Box<dyn BtcSource>> = vec![Box::new(fake.clone())];
    let (relay, watch) = (FakeRelay::default(), FakeRelay::default());
    let mut server = mockito::Server::new_async().await;
    let _answers = explorer_answers(&mut server).await;
    let explorer = HnsFansClient::new(&server.url());

    // The Seller's lock is mined before the light wallet follows its address.
    let bacct = store::account(&c, LIGHT_BUYER).unwrap().unwrap();
    fake.fund(
        &btc_account::address_at(&bacct.btc_xpub, NET, 0, 0).unwrap(),
        1_000_000,
    );
    let coins = btc_wallet::coins(srcs[0].as_ref(), &bacct, NET)
        .await
        .unwrap();
    let bc = commit::buyer_commit(&commit::BuyerCommitInput {
        master: &bm,
        account: 0,
        trade_index: 0,
        secret_nonce: &nonce,
        terms: &terms,
        policy: &p,
        btc_coins: &coins,
        btc_change_to: &btc_account::address_at(&bacct.btc_xpub, NET, 1, 0).unwrap(),
        btc_refund_to: &btc_account::address_at(&bacct.btc_xpub, NET, 0, 1).unwrap(),
        btc_rate: 1,
        hns_rate: 1,
        hns_to: &addr(&key("light buyer payout 3")),
    })
    .unwrap();
    let seller_btc_to = fx::btc_address(&fx::seller_master(), 0, 0);
    let (funding, _) = sellers_commit(&stand, &terms, &bc.btc_lock, &seller_btc_to).await;
    assert_eq!(send(&stand.full, &funding).await, Taken::Yes);
    stand.mine(1).await;
    let lock_addr = hns_htlc::lock_address(NET, &terms.hns_params().unwrap()).unwrap();
    assert!(stand.wallet.watch_address(&lock_addr).await.unwrap());
    tokio::time::sleep(LIGHT_FILTER_SETTLE).await;
    stand.mine(1).await;
    assert!(
        !crate::exchange_io::light::mined_here(&stand.spv, &funding.txid()).await,
        "the light wallet missed the lock"
    );

    // The Buyer's trade, committed, with the Seller's announcement, its
    // address recorded as watched (no late-watch reread of R4).
    let offer_key = relay_msg::new_relay_key();
    let offer = Offer {
        version: 1,
        network: NET.as_str().into(),
        side: Side::Sell,
        price_msat_per_hns: fx::PRICE,
        min_hns: 100_000_000,
        max_hns: 10_000_000_000,
        maker_relay_pubkey: relay_msg::relay_pubkey_hex(&offer_key),
        created_at: terms.start,
        expires_at: terms.start + 86_400,
        nonce: relay_msg::random_hex16(),
    }
    .sign(&offer_key)
    .unwrap();
    let t = Trade {
        profile_id: LIGHT_BUYER.into(),
        trade_id: terms.trade_id.clone(),
        network: NET.as_str().into(),
        role: Role::Buyer,
        maker: false,
        offer,
        trade_index: 0,
        relay_key: relay_msg::new_relay_key(),
        counterparty_key: None,
        hns_amount: terms.hns_amount,
        btc_sats: terms.btc_amount,
        price_msat: terms.price_msat_per_hns,
        terms: None,
        holdings: None,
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
        created_at: terms.start,
        updated_at: terms.start,
    };
    store::insert_trade(&c, &t).unwrap();
    let mut t = store::trade(&c, LIGHT_BUYER, &terms.trade_id)
        .unwrap()
        .unwrap();
    t.terms = Some(terms.clone());
    t.holdings = Some(bc.holdings.clone());
    t.hns_lock = Some((funding.txid(), 0));
    assert!(store::commit_trade(&c, &mut t, unix_now()).unwrap());
    store::mark_light_watched(&c, LIGHT_BUYER, &terms.trade_id, terms.start).unwrap();

    // The explorer shows the lock two blocks deep, paying the lock address.
    explorer_stand_in(
        &mut server,
        &stand.full_url(),
        &stand.key,
        &funding.txid(),
        None,
    )
    .await;
    tick_light_buyer(&c, &stand, &explorer, &srcs, &relay, &watch).await;
    let settings = crate::db::queries::get_settings(&c).unwrap();
    assert!(
        settings.contains_key(&crate::exchange_io::light::last_reread_key(NET)),
        "the step asked for a reread"
    );
    wait_for("the reread to bring the announced lock", || async {
        crate::exchange_io::light::mined_here(&stand.spv, &funding.txid()).await
    })
    .await;
}

// ------------------------------------------------------------ the spend alarm

/// The full node's JSON-RPC, for what the app's client does not call.
async fn full_rpc(
    stand: &LightStand,
    method: &str,
    params: serde_json::Value,
) -> serde_json::Value {
    reqwest::Client::new()
        .post(stand.full_url())
        .basic_auth("x", Some(&stand.key))
        .json(&serde_json::json!({ "method": method, "params": params }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

/// The explorer stand-in's list of the transactions on `address`, as the
/// full node indexes them (hash and height, newest first like HNSFans).
async fn explorer_lists(
    server: &mut mockito::Server,
    stand: &LightStand,
    address: &str,
) -> mockito::Mock {
    let txs: Vec<serde_json::Value> = reqwest::Client::new()
        .get(format!("{}/tx/address/{address}", stand.full_url()))
        .basic_auth("x", Some(&stand.key))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let mut result: Vec<serde_json::Value> = txs
        .iter()
        .map(|t| serde_json::json!({ "hash": t["hash"], "height": t["height"], "block": t["block"], "confirmations": t["confirmations"] }))
        .collect();
    result.reverse();
    server
        .mock(
            "GET",
            format!("/txs?address={address}&limit=50&offset=0").as_str(),
        )
        .with_body(serde_json::json!({ "result": result }).to_string())
        .create_async()
        .await
}

/// Ticket "The Seller's spend alarm", live: a light-mode Seller's node is cut
/// off from the full node (banned there) while the Buyer's claim is mined.
/// The explorer stand-in lists the claim on the lock address; the Seller's
/// step asks for a reread, and a later step that still misses it raises the
/// alarm. Back on the network, the reread brings the claim, the alarm ends
/// and the Seller claims the BTC with the secret from its own node.
#[tokio::test]
async fn live_a_spend_kept_from_the_light_seller_is_caught_through_the_explorer() {
    let Some(stand) = light_stand().await else {
        eprintln!("skip live_a_spend_kept: set HNS_IT_LIGHT_URL (scripts/regtest.sh start-light)");
        return;
    };
    let c = rusqlite::Connection::open_in_memory().unwrap();
    crate::db::migrations::run(&c).unwrap();
    let (bm, sm) = (fx::buyer_master(), fx::seller_master());
    enable_exchange(&c, LIGHT_SELLER, &sm);
    let p = Policy::for_network(NET);
    let nonce = keys::new_secret_nonce();
    let terms = terms_started_with(unix_now(), &nonce);
    let fake = FakeBtc::new(unix_now() as u32);
    let srcs: Vec<Box<dyn BtcSource>> = vec![Box::new(fake.clone())];
    let (relay, watch) = (FakeRelay::default(), FakeRelay::default());
    let mut server = mockito::Server::new_async().await;
    let explorer = HnsFansClient::new(&server.url());
    let lock_addr = hns_htlc::lock_address(NET, &terms.hns_params().unwrap()).unwrap();
    assert!(stand.wallet.watch_address(&lock_addr).await.unwrap());
    tokio::time::sleep(LIGHT_FILTER_SETTLE).await;

    // The Buyer's BTC lock (on the in-memory chain), the Seller's HNS lock
    // through its SPV node, both mined.
    let bacct_xpub = btc_account::account_xpub(&bm, NET, 0).unwrap();
    let bacct = store::Account {
        profile_id: "buyer".into(),
        network: NET.as_str().into(),
        btc_xpub: bacct_xpub,
        swap_xpub: keys::branch_xpub(&bm, NET, 0).unwrap(),
        account: 0,
        next_trade_index: 0,
        next_btc_receive: 0,
        next_btc_change: 0,
    };
    fake.fund(
        &btc_account::address_at(&bacct.btc_xpub, NET, 0, 0).unwrap(),
        1_000_000,
    );
    let coins = btc_wallet::coins(srcs[0].as_ref(), &bacct, NET)
        .await
        .unwrap();
    let bc = commit::buyer_commit(&commit::BuyerCommitInput {
        master: &bm,
        account: 0,
        trade_index: 0,
        secret_nonce: &nonce,
        terms: &terms,
        policy: &p,
        btc_coins: &coins,
        btc_change_to: &btc_account::address_at(&bacct.btc_xpub, NET, 1, 0).unwrap(),
        btc_refund_to: &btc_account::address_at(&bacct.btc_xpub, NET, 0, 1).unwrap(),
        btc_rate: 1,
        hns_rate: 1,
        hns_to: &addr(&key("alarm buyer payout")),
    })
    .unwrap();
    runner::send_btc(&srcs, &btc_htlc::encode_tx(&bc.funding))
        .await
        .unwrap();
    fake.mine(1);
    let sacct = store::account(&c, LIGHT_SELLER).unwrap().unwrap();
    let seller_btc_to = btc_account::address_at(&sacct.btc_xpub, NET, 0, 0).unwrap();
    let (funding, sc) = sellers_commit(&stand, &terms, &bc.btc_lock, &seller_btc_to).await;
    send_through_spv(&stand, &funding.to_hex()).await;
    relayed(&stand.full, &funding.txid()).await;
    stand.mine(1).await;

    // The Seller's trade, committed, its address watched with the terms.
    let offer_key = relay_msg::new_relay_key();
    let offer = Offer {
        version: 1,
        network: NET.as_str().into(),
        side: Side::Sell,
        price_msat_per_hns: fx::PRICE,
        min_hns: 100_000_000,
        max_hns: 10_000_000_000,
        maker_relay_pubkey: relay_msg::relay_pubkey_hex(&offer_key),
        created_at: terms.start,
        expires_at: terms.start + 86_400,
        nonce: relay_msg::random_hex16(),
    }
    .sign(&offer_key)
    .unwrap();
    let t = Trade {
        profile_id: LIGHT_SELLER.into(),
        trade_id: terms.trade_id.clone(),
        network: NET.as_str().into(),
        role: Role::Seller,
        maker: true,
        offer,
        trade_index: 0,
        relay_key: offer_key,
        counterparty_key: None,
        hns_amount: terms.hns_amount,
        btc_sats: terms.btc_amount,
        price_msat: terms.price_msat_per_hns,
        terms: None,
        holdings: None,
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
        created_at: terms.start,
        updated_at: terms.start,
    };
    store::insert_trade(&c, &t).unwrap();
    let mut t = store::trade(&c, LIGHT_SELLER, &terms.trade_id)
        .unwrap()
        .unwrap();
    t.terms = Some(terms.clone());
    t.holdings = Some(sc.holdings.clone());
    t.hns_lock = Some((sc.hns_lock.txid.clone(), sc.hns_lock.vout));
    assert!(store::commit_trade(&c, &mut t, unix_now()).unwrap());
    store::mark_light_watched(&c, LIGHT_SELLER, &terms.trade_id, terms.start).unwrap();
    let (c, stand, srcs, relay, watch, explorer) = (&c, &stand, &srcs, &relay, &watch, &explorer);
    let tick = |ahead: u64| async move {
        job::tick_with(
            &Ctx {
                conn: c,
                profile_id: LIGHT_SELLER,
                network: NET,
                policy: Policy::for_network(NET),
                node: Some(&stand.spv),
                sources: srcs,
                relay: Some(relay as &dyn MeetingPoint),
                watchtower: Some(watch as &dyn Watchtower),
                now: unix_now() + ahead,
            },
            Some(explorer as &dyn LockExplorer),
        )
        .await
    };

    // Node and explorer agree: no alarm.
    let listed = explorer_lists(&mut server, stand, &lock_addr).await;
    tick(0).await;
    let st = the_trade(c, LIGHT_SELLER);
    assert!(
        matches!(st.status, Some(Status::AwaitingReveal { .. })),
        "{:?} {:?}",
        st.status,
        st.last_error
    );
    listed.remove_async().await;

    // Cut off: the full node bans the SPV node, the Buyer's claim is mined.
    // hsd bans the host and drops the peer named with its port
    // (`net/pool.js` `ban` looks the peer up by `hostname`).
    let peer = full_rpc(stand, "getpeerinfo", serde_json::json!([])).await["result"][0]["addr"]
        .as_str()
        .expect("the SPV node is the full node's peer")
        .to_owned();
    full_rpc(stand, "setban", serde_json::json!([peer, "add"])).await;
    wait_for("the SPV node to be cut off", || async {
        full_rpc(stand, "getpeerinfo", serde_json::json!([])).await["result"]
            .as_array()
            .is_some_and(|p| p.is_empty())
    })
    .await;
    let secret = keys::trade_keys(&bm, NET, 0, 0).unwrap().secret(&nonce);
    let mut h = [0u8; 32];
    hex::decode_to_slice(funding.txid(), &mut h).unwrap();
    let claim = bc
        .hns_claim
        .finish(
            NET,
            &terms.hns_params().unwrap(),
            Outpoint { hash: h, index: 0 },
            &secret,
        )
        .unwrap();
    assert_eq!(send(&stand.full, &claim).await, Taken::Yes);
    mine(&stand.full, 2, &addr(&key("miner"))).await;
    assert!(!crate::exchange_io::light::mined_here(&stand.spv, &claim.txid()).await);

    // The explorer lists the claim: a reread is asked, then the alarm.
    let _listed = explorer_lists(&mut server, stand, &lock_addr).await;
    tick(0).await;
    assert!(store::light_marks(c, LIGHT_SELLER, &terms.trade_id)
        .unwrap()
        .alarm_reread_at
        .is_some());
    // Not back from the reread (cut off), so not yet the alarm.
    let r = tick(0).await;
    assert!(r.events.is_empty(), "{:?}", r.events);
    // Ten minutes on, a node that did not come back raises it.
    let r = tick(crate::exchange_io::light::ALARM_GRACE_SECS + 1).await;
    let st = the_trade(c, LIGHT_SELLER);
    assert_eq!(
        st.status,
        Some(Status::NeedsAttention {
            reason: crate::noncustodial::exchange::engine::Attention::SpendNotShown,
            chain: crate::noncustodial::exchange::engine::Chain::Hns,
        })
    );
    assert!(
        r.events
            .iter()
            .any(|e| matches!(e, job::Event::SpendNotShown { .. })),
        "{:?}",
        r.events
    );

    // Back on the network: the reread brings the claim, the Seller claims.
    full_rpc(stand, "setban", serde_json::json!(["127.0.0.1", "remove"])).await;
    wait_for("the reread to bring the claim", || async {
        crate::exchange_io::light::mined_here(&stand.spv, &claim.txid()).await
    })
    .await;
    stand.settle().await;
    tick(0).await;
    let st = the_trade(c, LIGHT_SELLER);
    assert!(
        matches!(st.status, Some(Status::Claiming { .. })),
        "{:?} {:?}",
        st.status,
        st.last_error
    );
    assert!(store::light_marks(c, LIGHT_SELLER, &terms.trade_id)
        .unwrap()
        .alarm_reread_at
        .is_none());
    let lock_op = bitcoin::OutPoint {
        txid: btc_htlc::parse_txid(&bc.btc_lock.txid).unwrap(),
        vout: bc.btc_lock.vout,
    };
    assert!(
        fake.spender_of(&lock_op).is_some(),
        "the Seller claimed the BTC"
    );
}

/// Ticket "The switch, the words and the documents", live: both sides in
/// light mode, each with its own light wallet on the SPV node. The Seller
/// answers the take and watches the lock; the Buyer keeps the terms and
/// watches it too; the Seller's lock and the Buyer's claim both go out
/// through the SPV node; the Buyer reveals only with the explorer stand-in's
/// agreement; both end Completed.
#[tokio::test]
async fn live_a_trade_completes_with_both_sides_in_light_mode() {
    let Some(stand) = light_stand().await else {
        eprintln!("skip live_a_trade_completes_with_both_sides: set HNS_IT_LIGHT_URL (scripts/regtest.sh start-light)");
        return;
    };
    let (buyer_node, buyer_wallet) = stand.another_light_client().await;
    let c = rusqlite::Connection::open_in_memory().unwrap();
    crate::db::migrations::run(&c).unwrap();
    let (bm, sm) = (fx::buyer_master(), fx::seller_master());
    enable_exchange(&c, LIGHT_BUYER, &bm);
    enable_exchange(&c, LIGHT_SELLER, &sm);
    let fake = FakeBtc::new(unix_now() as u32);
    let srcs: Vec<Box<dyn BtcSource>> = vec![Box::new(fake.clone())];
    let (relay, watch) = (FakeRelay::default(), FakeRelay::default());
    let p = Policy::for_network(NET);
    let mut server = mockito::Server::new_async().await;
    let _answers = explorer_answers(&mut server).await;
    let explorer = HnsFansClient::new(&server.url());

    // The light Seller's offer; the light Buyer takes it.
    let offer_key = relay_msg::new_relay_key();
    let offer = Offer {
        version: 1,
        network: NET.as_str().into(),
        side: Side::Sell,
        price_msat_per_hns: 20_000,
        min_hns: 100_000_000,
        max_hns: 10_000_000_000,
        maker_relay_pubkey: relay_msg::relay_pubkey_hex(&offer_key),
        created_at: unix_now(),
        expires_at: unix_now() + 86_400,
        nonce: relay_msg::random_hex16(),
    }
    .sign(&offer_key)
    .unwrap();
    store::insert_offer(
        &c,
        LIGHT_SELLER,
        &store::OwnOffer {
            id: offer.offer.id(),
            network: NET.as_str().into(),
            side: Side::Sell,
            signed: offer.clone(),
            relay_key: offer_key,
            live: true,
            last_published_at: None,
            last_error: None,
            total_hns: None,
        },
        unix_now(),
    )
    .unwrap();
    let amount = 1_000_000_000u64;
    let acct = store::account(&c, LIGHT_BUYER).unwrap().unwrap();
    let index = store::take_trade_indexes(&c, LIGHT_BUYER, 1).unwrap();
    let (hpk, bpk) = keys::trade_pubkeys(&acct.swap_xpub, index).unwrap();
    let nonce = keys::new_secret_nonce();
    let req = TakeRequest {
        hns_amount: amount,
        hns_pubkey: hex::encode(hpk),
        btc_pubkey: hex::encode(bpk),
        hash: Some(hex::encode(
            keys::trade_keys(&bm, NET, 0, index).unwrap().hash(&nonce),
        )),
        start: unix_now(),
    };
    let taker_key = relay_msg::new_relay_key();
    let trade_id = relay_msg::random_hex16();
    store::insert_trade(
        &c,
        &Trade {
            profile_id: LIGHT_BUYER.into(),
            trade_id: trade_id.clone(),
            network: NET.as_str().into(),
            role: Role::Buyer,
            maker: false,
            offer: offer.clone(),
            trade_index: index,
            relay_key: taker_key,
            counterparty_key: Some(offer.offer.maker_relay_pubkey.clone()),
            hns_amount: amount,
            btc_sats: 20_000,
            price_msat: 20_000,
            terms: None,
            holdings: None,
            status: None,
            declined: None,
            last_error: None,
            watchtower: "none".into(),
            hns_lock: None,
            request: Some(req.clone()),
            secret_nonce: Some(nonce),
            terminal_at: None,
            finished: false,
            version: 0,
            created_at: unix_now(),
            updated_at: unix_now(),
        },
    )
    .unwrap();
    let msg = |from: &secp256k1::SecretKey, to: String, body: Body| {
        Message {
            version: 1,
            network: NET.as_str().into(),
            offer_id: offer.offer.id(),
            trade_id: trade_id.clone(),
            from: relay_msg::relay_pubkey_hex(from),
            to,
            sent_at: unix_now(),
            body,
        }
        .sign(from)
        .unwrap()
    };
    relay
        .send(
            &msg(
                &taker_key,
                offer.offer.maker_relay_pubkey.clone(),
                Body::Take(req),
            ),
            &taker_key,
        )
        .await
        .unwrap();
    run_light(
        &c,
        LIGHT_SELLER,
        &stand.spv,
        &srcs,
        &relay,
        &watch,
        &explorer,
    )
    .await;
    run_light(
        &c,
        LIGHT_BUYER,
        &buyer_node,
        &srcs,
        &relay,
        &watch,
        &explorer,
    )
    .await;
    let bt = the_trade(&c, LIGHT_BUYER);
    let terms = bt.terms.clone().expect("the light Buyer kept the terms");
    let lock_addr = hns_htlc::lock_address(NET, &terms.hns_params().unwrap()).unwrap();
    assert!(
        stand.wallet.watches(&lock_addr).await.unwrap(),
        "the Seller's wallet"
    );
    assert!(
        buyer_wallet.watches(&lock_addr).await.unwrap(),
        "the Buyer's wallet"
    );

    // The Buyer's Commit (its light-mode gate passes) and BTC lock.
    assert_eq!(
        crate::exchange_io::light::ready_to_commit(
            &buyer_node,
            Some(&explorer),
            Role::Buyer,
            &terms
        )
        .await,
        None
    );
    fake.fund(
        &btc_account::address_at(&acct.btc_xpub, NET, 0, 0).unwrap(),
        1_000_000,
    );
    let coins = btc_wallet::coins(srcs[0].as_ref(), &acct, NET)
        .await
        .unwrap();
    let bc = commit::buyer_commit(&commit::BuyerCommitInput {
        master: &bm,
        account: 0,
        trade_index: bt.trade_index,
        secret_nonce: &nonce,
        terms: &terms,
        policy: &p,
        btc_coins: &coins,
        btc_change_to: &btc_account::address_at(&acct.btc_xpub, NET, 1, 0).unwrap(),
        btc_refund_to: &btc_account::address_at(&acct.btc_xpub, NET, 0, 1).unwrap(),
        btc_rate: 1,
        hns_rate: 1,
        hns_to: &addr(&key("both light buyer payout")),
    })
    .unwrap();
    let mut bt = bt;
    bt.holdings = Some(bc.holdings.clone());
    assert!(store::commit_trade(&c, &mut bt, unix_now()).unwrap());
    runner::send_btc(&srcs, &btc_htlc::encode_tx(&bc.funding))
        .await
        .unwrap();
    relay
        .send(
            &msg(
                &taker_key,
                terms.seller_relay_pubkey.clone(),
                Body::BtcLocked(LockAnnouncement {
                    terms_id: terms.id(),
                    txid: bc.btc_lock.txid.clone(),
                    vout: bc.btc_lock.vout,
                }),
            ),
            &taker_key,
        )
        .await
        .unwrap();
    fake.mine(1);
    run_light(
        &c,
        LIGHT_SELLER,
        &stand.spv,
        &srcs,
        &relay,
        &watch,
        &explorer,
    )
    .await;
    let st = the_trade(&c, LIGHT_SELLER);
    assert!(
        matches!(st.status, Some(Status::AwaitingSellerCommit { .. })),
        "{:?}",
        st.status
    );

    // The Seller's lock through the SPV node.
    let sacct = store::account(&c, LIGHT_SELLER).unwrap().unwrap();
    let seller_btc_to = btc_account::address_at(&sacct.btc_xpub, NET, 0, 0).unwrap();
    let btc_lock = st.holdings.as_ref().unwrap().btc_lock.clone().unwrap();
    let (funding, sc) = sellers_commit(&stand, &terms, &btc_lock, &seller_btc_to).await;
    let mut st = st;
    st.holdings = Some(sc.holdings.clone());
    st.hns_lock = Some((sc.hns_lock.txid.clone(), sc.hns_lock.vout));
    assert!(store::commit_trade(&c, &mut st, unix_now()).unwrap());
    send_through_spv(&stand, &funding.to_hex()).await;
    relayed(&stand.full, &funding.txid()).await;
    stand.mine(1).await;

    // The Buyer reveals through the SPV node once the explorer agrees.
    explorer_stand_in(
        &mut server,
        &stand.full_url(),
        &stand.key,
        &funding.txid(),
        None,
    )
    .await;
    run_light(
        &c,
        LIGHT_BUYER,
        &buyer_node,
        &srcs,
        &relay,
        &watch,
        &explorer,
    )
    .await;
    let bt = the_trade(&c, LIGHT_BUYER);
    assert_eq!(bt.status, Some(Status::Revealing), "{:?}", bt.last_error);
    wait_for("the full node to receive the Buyer's claim", || async {
        hns_observe::observe(&stand.full, &terms, None, false)
            .await
            .is_ok_and(|s| s.revealed.is_some())
    })
    .await;
    stand.mine(1).await;

    // The light Seller reads the claim from its own light wallet.
    run_light(
        &c,
        LIGHT_SELLER,
        &stand.spv,
        &srcs,
        &relay,
        &watch,
        &explorer,
    )
    .await;
    let st = the_trade(&c, LIGHT_SELLER);
    assert!(
        matches!(st.status, Some(Status::Claiming { .. })),
        "{:?} {:?}",
        st.status,
        st.last_error
    );
    fake.mine(1);
    run_light(
        &c,
        LIGHT_BUYER,
        &buyer_node,
        &srcs,
        &relay,
        &watch,
        &explorer,
    )
    .await;
    run_light(
        &c,
        LIGHT_SELLER,
        &stand.spv,
        &srcs,
        &relay,
        &watch,
        &explorer,
    )
    .await;
    assert_eq!(the_trade(&c, LIGHT_BUYER).status, Some(Status::Completed));
    assert_eq!(the_trade(&c, LIGHT_SELLER).status, Some(Status::Completed));
}

/// One exchange tick of `profile` on `node` with the explorer stand-in.
async fn run_light(
    c: &rusqlite::Connection,
    profile: &str,
    node: &NodeRpcClient,
    srcs: &[Box<dyn BtcSource>],
    relay: &FakeRelay,
    watch: &FakeRelay,
    explorer: &HnsFansClient,
) {
    let r = job::tick_with(
        &Ctx {
            conn: c,
            profile_id: profile,
            network: NET,
            policy: Policy::for_network(NET),
            node: Some(node as &dyn NodeRpc),
            sources: srcs,
            relay: Some(relay as &dyn MeetingPoint),
            watchtower: Some(watch as &dyn Watchtower),
            now: unix_now(),
        },
        Some(explorer as &dyn LockExplorer),
    )
    .await;
    for e in &r.errors {
        eprintln!("{profile}: {e}");
    }
}

/// Spec 2026-12-08 R11: a light-mode sync runs the exchange step, the
/// daemon's as the app's. Regression: `run_sync_steps` ran it only on a full
/// node, next to Shakedex, so a light-mode Seller's offers were not renewed
/// and a take went unanswered until the Exchange page's Refresh. Seen here
/// by the step publishing the profile's live offer on its relay.
#[tokio::test]
async fn live_a_light_mode_sync_runs_the_exchange_step() {
    let Some((full_url, spv_url, key)) = light_env() else {
        eprintln!(
            "skip live_a_light_mode_sync: set HNS_IT_LIGHT_URL (scripts/regtest.sh start-light)"
        );
        return;
    };
    let full = NodeRpcClient::new(&full_url, &key, ChainSource::LocalNode);
    let spv = NodeRpcClient::new(&spv_url, &key, ChainSource::SpvNode);
    let acct = unique_acct();
    let (addr, _, _) = leaf00_at(acct);
    let profile = crate::commands::secure_prompt::random_id();
    let (db_path, _app) =
        crate::tests::live_node_it::file_backed_app_as(&spv_url, &key, acct, &profile);

    let mut relay = mockito::Server::new_async().await;
    let published = relay
        .mock("POST", "/v1/offers")
        .with_status(201)
        .with_body("{}")
        .create_async()
        .await;
    let _reads = relay
        .mock("GET", mockito::Matcher::Any)
        .with_body(r#"{"now":0,"offers":[],"messages":[]}"#)
        .create_async()
        .await;
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        db::queries::set_setting(&conn, "node_mode", "spv").unwrap();
        db::queries::set_setting(&conn, "exchange_light_mode", "true").unwrap();
        db::queries::set_setting(
            &conn,
            &format!("exchange_relay_url.{}", NET.as_str()),
            &relay.url(),
        )
        .unwrap();
        enable_exchange(&conn, &profile, &fx::seller_master());
        // A live sell offer the step has not published yet.
        let offer_key = relay_msg::new_relay_key();
        let offer = Offer {
            version: 1,
            network: NET.as_str().into(),
            side: Side::Sell,
            price_msat_per_hns: 20_000,
            min_hns: 100_000_000,
            max_hns: 1_000_000_000,
            maker_relay_pubkey: relay_msg::relay_pubkey_hex(&offer_key),
            created_at: unix_now(),
            expires_at: unix_now() + 86_400,
            nonce: relay_msg::random_hex16(),
        }
        .sign(&offer_key)
        .unwrap();
        store::insert_offer(
            &conn,
            &profile,
            &store::OwnOffer {
                id: offer.offer.id(),
                network: NET.as_str().into(),
                side: Side::Sell,
                signed: offer,
                relay_key: offer_key,
                live: true,
                last_published_at: None,
                last_error: None,
                total_hns: None,
            },
            unix_now(),
        )
        .unwrap();
    }

    full.generate_to_address(2, &addr).await.expect("mine");
    wait_for("the SPV node to reach the tip", || {
        spv_caught_up(&full, &spv)
    })
    .await;
    // The first sync makes the light wallet and its node rereads the chain,
    // so the exchange waits (R2); a later sync, once the node is back, steps
    // the exchange and publishes the offer.
    wait_for("a light-mode sync to step the exchange", || {
        let (db_path, profile, published) = (&db_path, &profile, &published);
        async move {
            sync(db_path, profile).await;
            published.matched_async().await
        }
    })
    .await;
}
