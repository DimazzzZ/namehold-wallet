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
    account_xpub_at, draft_status, file_backed_app, leaf00_at, unique_acct, unlock, PROFILE,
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

async fn sync(db_path: &std::path::Path) -> SyncStatus {
    let status = std::sync::Arc::new(tokio::sync::Mutex::new(SyncStatus::default()));
    run_sync_steps(&status, db_path.to_str().unwrap(), PROFILE, SyncCaller::App).await;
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
    let (db_path, app) = file_backed_app(&spv_url, &key, acct);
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
    let first = sync(&db_path).await;
    // The rescan resets the SPV chain, so the node is behind for the rest of
    // this run and regtest has no explorer to stand in: only those errors.
    assert!(
        first.errors.iter().all(|e| e.contains("not synced")),
        "first sync: {:?}",
        first.errors
    );
    let wallet = SpvWallet::new(&wallet_url_for_node(&spv_url).unwrap(), &key, PROFILE);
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
    let second = sync(&db_path).await;
    assert!(second.errors.is_empty(), "second sync: {:?}", second.errors);
    unlock(&app);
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
        spv,
        wallet,
        wallet_url,
        key,
    })
}

impl LightStand {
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
