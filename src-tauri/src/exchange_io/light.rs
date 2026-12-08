//! The exchange in light mode (spec 2026-12-08): the profile's own SPV node
//! follows a trade's HNS lock through the light wallet.
//!
//! - [`ready`]: whether light mode can serve the exchange now (R2);
//! - [`ensure_watched`]: the trade's lock address in the light wallet (R3);
//! - [`prepare_step`]: every step makes sure of it, and rereads the chain once
//!   for a trade whose address was added late (R4).

use std::collections::HashMap;

use crate::error::AppError;
use crate::exchange_io::env::{
    NEEDS_LIGHT_EXPLORER_SILENT, NEEDS_LIGHT_FIRST_SYNC, NEEDS_LIGHT_LOCK_NOT_WATCHED,
    NEEDS_LIGHT_NODE_SYNCED, NEEDS_LIGHT_NO_EXPLORER, NEEDS_LIGHT_WALLET_BEHIND,
};
use crate::noncustodial::exchange::engine::Role;
use crate::noncustodial::exchange::hns_htlc;
use crate::noncustodial::exchange::terms::Terms;
use crate::noncustodial::network::Network;
use crate::noncustodial::node_rpc::NodeRpc;
use crate::noncustodial::spv_wallet::LIGHT_FILTER_SETTLE;

/// The setting that holds the tip a network's light-mode node had when a
/// step last asked it to reread (R4): [`ready`] waits until it is back.
pub fn reread_tip_key(network: Network) -> String {
    format!("light_reread_tip.{}", network.as_str())
}

/// The protected setting that turns the exchange in light mode on.
pub const SETTING: &str = "exchange_light_mode";

/// Whether the user turned the exchange in light mode on (R1). Off unless
/// the setting reads exactly `true`.
pub fn setting_on(settings: &HashMap<String, String>) -> bool {
    settings.get(SETTING).is_some_and(|v| v.trim() == "true")
}

/// Why light mode cannot serve the exchange now, or `None` (R2). `None` too
/// for a node that is not light mode's, which is asked nothing. In light
/// mode: the first Sync must have asked hsd to reread the chain for this
/// wallet (`light_wallet_rescanned.<profile id>`), the node must be synced by
/// the shared rule, and the node's wallets must have read up to its tip: a
/// wallet behind it (its first reread, or a later one) does not yet hold
/// what the chain holds, and an absence read from it would mean nothing. A
/// node rereading for a trade is not ready until it is back at the tip it
/// had when the step asked ([`reread_tip_key`]).
pub async fn ready(
    node: &dyn NodeRpc,
    settings: &HashMap<String, String>,
    profile_id: &str,
    network: Network,
    now: u64,
) -> Option<&'static str> {
    if !node.light_wallet() {
        return None;
    }
    if !crate::noncustodial::spv_wallet::light_rescanned(settings, profile_id) {
        return Some(NEEDS_LIGHT_FIRST_SYNC);
    }
    let Ok(info) = node.get_blockchain_info().await else {
        return Some(NEEDS_LIGHT_NODE_SYNCED);
    };
    if !info.is_current(network.as_str(), now) {
        return Some(NEEDS_LIGHT_NODE_SYNCED);
    }
    // A reread resets the SPV node's own chain to the reread's height, so its
    // blocks, headers and wallets agree with each other all along: only the
    // tip it had when the step asked tells when it is back.
    let asked_at_tip = settings
        .get(&reread_tip_key(network))
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0);
    if info.blocks < asked_at_tip {
        return Some(NEEDS_LIGHT_WALLET_BEHIND);
    }
    match node.light_wallet_height().await {
        Ok(h) if h >= info.blocks => None,
        _ => Some(NEEDS_LIGHT_WALLET_BEHIND),
    }
}

/// What [`ensure_watched`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Watch {
    /// The light wallet already followed the lock address.
    Already,
    /// It was added now, and the node's filter has had time to reach its
    /// peers.
    Added,
}

/// Make the light wallet follow the HNS lock address of `terms` (R3). When
/// it is added now, waits [`LIGHT_FILTER_SETTLE`]: a block that comes before
/// hsd sends the grown filter to its peers is filtered without it.
pub async fn ensure_watched(node: &dyn NodeRpc, terms: &Terms) -> Result<Watch, AppError> {
    let address = hns_htlc::lock_address(terms.network()?, &terms.hns_params()?)?;
    if node.light_watch(&address).await? {
        tokio::time::sleep(LIGHT_FILTER_SETTLE).await;
        Ok(Watch::Added)
    } else {
        Ok(Watch::Already)
    }
}

/// The height a reread for a trade starts from (R4): below the tip by twice
/// the blocks that ten-minute spacing gives for the time since the trade
/// start `t0` (a part of ten minutes counts whole), and twelve more. Twice,
/// because blocks come faster than their spacing at times; never below 0.
pub fn reread_height(tip: i64, t0: u64, now: u64) -> u32 {
    let blocks = now.saturating_sub(t0).div_ceil(600);
    let back = blocks.saturating_mul(2).saturating_add(12);
    let h = (tip.max(0) as u64).saturating_sub(back);
    // A height past u32 is past any chain hsd serves; hsd takes a u32.
    u32::try_from(h).unwrap_or(u32::MAX)
}

/// What [`prepare_step`] did.
#[derive(Debug, Default)]
pub struct Prepared {
    /// The node was asked to reread the chain, or a reread a late trade needs
    /// could not be asked (R4): what it shows is not the chain, so this step
    /// reads nothing of HNS. A refused R8 reread does not set it: the
    /// trade's address was watched in time, only one lock may be missing.
    pub reread: bool,
    pub errors: Vec<String>,
}

/// Before a light-mode step (R4): the lock address of every open trade with
/// terms is in the light wallet. Terms are kept only once their address is
/// watched (R3), so a trade with no record of its watch, or whose address had
/// to be added again, was not followed for some time (a switch to light mode
/// in mid-trade, a light wallet made again), and a block of that time may
/// hold its lock or its spend: the node rereads the chain from below the
/// trade start, once per trade. Several such trades share one reread, from
/// the lowest of their heights. A trade is recorded as watched only once the
/// reread it needed was taken, so a refused one is asked for on the next
/// step; one trade's failure does not stop the others.
pub async fn prepare_step(
    conn: &rusqlite::Connection,
    profile_id: &str,
    network: Network,
    node: &dyn NodeRpc,
    explorer: Option<&dyn LockExplorer>,
    now: u64,
) -> Result<Prepared, AppError> {
    use crate::exchange_io::store;
    let mut out = Prepared::default();
    let mut late: Vec<(String, u64)> = Vec::new();
    // Buyers' trades whose Seller announced a lock: R8 below.
    let mut announced: Vec<(String, String, u64)> = Vec::new();
    for t in store::trades(conn, profile_id)? {
        if t.finished || t.network != network.as_str() {
            continue;
        }
        let Some(terms) = &t.terms else { continue };
        let marks = store::light_marks(conn, profile_id, &t.trade_id)?;
        let watch = match ensure_watched(node, terms).await {
            Ok(w) => w,
            Err(e) => {
                out.errors.push(format!(
                    "light mode: the lock address of {} is not watched: {e}",
                    t.trade_id
                ));
                continue;
            }
        };
        if (watch == Watch::Added || marks.watched_at.is_none()) && marks.reread_at.is_none() {
            late.push((t.trade_id.clone(), terms.start));
            continue;
        }
        store::mark_light_watched(conn, profile_id, &t.trade_id, now)?;
        if t.role == Role::Buyer {
            if let (Some((txid, _)), Some(h)) = (&t.hns_lock, &t.holdings) {
                if h.committed && h.sent.hns_claim_at.is_none() {
                    let lock = hns_htlc::lock_address(network, &terms.hns_params()?)?;
                    announced.push((txid.clone(), lock, terms.start));
                }
            }
        }
    }
    if late.is_empty() {
        return reread_for_announced_lock(conn, network, node, explorer, &announced, now, out)
            .await;
    }
    let asked = match node.get_blockchain_info().await {
        Ok(info) => {
            let from = late
                .iter()
                .map(|(_, t0)| reread_height(info.blocks, *t0, now))
                .min()
                .unwrap_or(0);
            node.light_reread(from).await.map(|()| info.blocks)
        }
        Err(e) => Err(e),
    };
    let tip = match asked {
        Ok(tip) => tip,
        Err(e) => {
            // The late trades' wallet lacks the blocks from before their
            // addresses were watched: reading it now would read less than
            // the chain, so this step reads nothing of HNS (fail closed).
            out.errors
                .push(format!("light mode: the reread was not asked: {e}"));
            out.reread = true;
            return Ok(out);
        }
    };
    record_reread(conn, network, tip, now)?;
    for (id, _) in &late {
        store::mark_light_reread(conn, profile_id, id, now)?;
        store::mark_light_watched(conn, profile_id, id, now)?;
    }
    out.reread = true;
    Ok(out)
}

/// The setting that holds when a network's light-mode node was last asked to
/// reread for the exchange (R8, R9 limit their rereads by it).
pub fn last_reread_key(network: Network) -> String {
    format!("light_last_reread_at.{}", network.as_str())
}

/// The least time between two rereads asked for an announced lock or a
/// spend the explorer shows (R8, R9): a reread resets the node's chain for
/// every light wallet on it.
pub const REREAD_EVERY_SECS: u64 = 30 * 60;

/// Whether a reread for the exchange may be asked at `now`: none in the last
/// [`REREAD_EVERY_SECS`] (R8, R9).
fn reread_due(conn: &rusqlite::Connection, network: Network, now: u64) -> Result<bool, AppError> {
    let last = crate::db::queries::get_settings(conn)?
        .get(&last_reread_key(network))
        // Written only by `record_reread`; a value that does not parse
        // limits nothing, and the next reread writes a good one.
        .and_then(|v| v.parse::<u64>().ok());
    Ok(!last.is_some_and(|t| now < t.saturating_add(REREAD_EVERY_SECS)))
}

/// How long after the alarm's reread was asked the alarm is raised although
/// the node is not back from it: a node kept from its peers may never come
/// back, and the Seller must hear of it in time.
pub const ALARM_GRACE_SECS: u64 = 10 * 60;

/// Record a reread asked at `now` with the node at `tip`: [`ready`] waits
/// until the node is back there.
fn record_reread(
    conn: &rusqlite::Connection,
    network: Network,
    tip: i64,
    now: u64,
) -> Result<(), AppError> {
    let key = reread_tip_key(network);
    let before = crate::db::queries::get_settings(conn)?
        .get(&key)
        .and_then(|v| v.parse::<i64>().ok())
        // No record yet: nothing to wait for.
        .unwrap_or(0);
    crate::db::queries::set_setting(conn, &key, &tip.max(before).to_string())?;
    crate::db::queries::set_setting(conn, &last_reread_key(network), &now.to_string())
}

/// R8: a lock the Seller announced (`hns_locked`) that the explorer shows at
/// least two blocks deep under the node's tip, and the light wallet does not
/// have in a block, means the node missed it: it rereads from below the
/// trade start, at most once in [`REREAD_EVERY_SECS`].
async fn reread_for_announced_lock(
    conn: &rusqlite::Connection,
    network: Network,
    node: &dyn NodeRpc,
    explorer: Option<&dyn LockExplorer>,
    announced: &[(String, String, u64)],
    now: u64,
    mut out: Prepared,
) -> Result<Prepared, AppError> {
    let Some(explorer) = explorer else {
        return Ok(out);
    };
    if announced.is_empty() {
        return Ok(out);
    }
    if !reread_due(conn, network, now)? {
        return Ok(out);
    }
    // Best effort: a node that does not answer is asked again next step.
    let Ok(info) = node.get_blockchain_info().await else {
        return Ok(out);
    };
    let mut from: Option<u32> = None;
    for (txid, lock, t0) in announced {
        if mined_here(node, txid).await {
            continue;
        }
        // No answer, or an unknown or unmined transaction: nothing to reread
        // for yet.
        let Ok(Some((_, height))) = explorer.tx_block(txid).await else {
            continue;
        };
        if info.blocks - height + 1 < 2 {
            continue;
        }
        // The Seller's word names the transaction: only one the explorer
        // shows paying this trade's lock address counts, or any mined
        // transaction would make the node reread.
        if !matches!(explorer.tx_pays(txid, lock).await, Ok(true)) {
            continue;
        }
        let h = reread_height(info.blocks, *t0, now);
        from = Some(from.map_or(h, |f| f.min(h)));
    }
    let Some(from) = from else {
        return Ok(out);
    };
    // Recorded before it is asked: a reread whose record could not be written
    // would otherwise be asked again on every step.
    record_reread(conn, network, info.blocks, now)?;
    match node.light_reread(from).await {
        Ok(()) => out.reread = true,
        Err(e) => out.errors.push(format!(
            "light mode: the reread for an announced lock was not asked: {e}"
        )),
    }
    Ok(out)
}

/// Whether the light wallet has `txid` in a block: its own record names a
/// block hash. Any other answer (none, an error, an unmined record) is no.
pub async fn mined_here(node: &dyn NodeRpc, txid: &str) -> bool {
    node.get_raw_transaction(txid)
        .await
        .is_ok_and(|t| t.get("blockhash").is_some_and(serde_json::Value::is_string))
}

/// The explorer as the exchange in light mode asks it (R7, R8, ADR-0007).
#[async_trait::async_trait]
pub trait LockExplorer: Send + Sync {
    /// The block hash and height it names for `txid`; `None` when it does
    /// not know the transaction or has it in no block.
    async fn tx_block(&self, txid: &str) -> Result<Option<(String, i64)>, AppError>;
    /// Whether it answers at all.
    async fn answers(&self) -> bool;
    /// Whether it shows `txid` paying `address`.
    async fn tx_pays(&self, txid: &str, address: &str) -> Result<bool, AppError>;
    /// The newest transactions on `address` with their heights (-1 when in
    /// no block) and confirmations.
    async fn address_txs(&self, address: &str) -> Result<Vec<(String, i64, u64)>, AppError>;
}

#[async_trait::async_trait]
impl LockExplorer for crate::providers::hnsfans::HnsFansClient {
    async fn tx_block(&self, txid: &str) -> Result<Option<(String, i64)>, AppError> {
        crate::providers::hnsfans::HnsFansClient::tx_block(self, txid).await
    }
    async fn address_txs(&self, address: &str) -> Result<Vec<(String, i64, u64)>, AppError> {
        // A lock address holds a lock, a claim or a refund, and whatever
        // strangers pay it: fifty is far more than a trade makes.
        crate::providers::hnsfans::HnsFansClient::address_txs(self, address, 50).await
    }
    async fn tx_pays(&self, txid: &str, address: &str) -> Result<bool, AppError> {
        Ok(self
            .tx_output_addresses(txid)
            .await?
            .iter()
            .any(|a| a == address))
    }
    /// Stricter than `HnsFansClient::health`, which counts a 5xx as
    /// reachable: only a 2xx is an explorer that answers.
    async fn answers(&self) -> bool {
        self.get_with_fallback_explorer("/txs?limit=1")
            .await
            .is_ok_and(|r| r.status().is_success())
    }
}

/// The explorer of `network` as the settings name it, for light mode.
pub fn explorer(
    settings: &HashMap<String, String>,
    network: Network,
) -> Option<crate::providers::hnsfans::HnsFansClient> {
    crate::providers::explorer_client_from_settings(settings, network)
}

/// Why the exchange in light mode cannot start a trade for want of an
/// explorer, or `None` (R2): the network has none, or it does not answer.
/// Only the commands ask this; a trade under way keeps its steps without
/// the explorer, which can only stop a reveal (R7).
pub async fn explorer_refusal(explorer: Option<&dyn LockExplorer>) -> Option<&'static str> {
    match explorer {
        None => Some(NEEDS_LIGHT_NO_EXPLORER),
        Some(e) if !e.answers().await => Some(NEEDS_LIGHT_EXPLORER_SILENT),
        Some(_) => None,
    }
}

/// Whether the explorer names, for the HNS lock's transaction `txid`, the
/// block hash and the height the light wallet has for it (R7). Anything
/// else (no explorer, no answer, an unknown or unmined transaction, another
/// block, a wallet that has it in no block) is no agreement.
pub async fn explorer_agreement(
    node: &dyn NodeRpc,
    explorer: Option<&dyn LockExplorer>,
    txid: &str,
) -> bool {
    let Some(explorer) = explorer else {
        return false;
    };
    let Ok(ours) = node.get_raw_transaction(txid).await else {
        return false;
    };
    let (Some(block), Some(height)) = (
        ours.get("blockhash").and_then(serde_json::Value::as_str),
        ours.get("height").and_then(serde_json::Value::as_i64),
    ) else {
        return false;
    };
    if height < 0 {
        return false;
    }
    matches!(
        explorer.tx_block(txid).await,
        Ok(Some((b, h))) if b == block && h == height
    )
}

/// Whether a light-mode step must ask the explorer before it counts `h`'s
/// HNS lock as confirmed (R7): a Buyer whose claim is not out yet. A Buyer
/// whose claim is out keeps claiming (the secret is public), and a Seller
/// reveals nothing.
pub fn needs_agreement(
    node: &dyn NodeRpc,
    h: &crate::noncustodial::exchange::engine::Holdings,
) -> bool {
    node.light_wallet() && h.role == Role::Buyer && h.sent.hns_claim_at.is_none()
}

/// Why this party's Commit is refused in light mode, or `None` (R5). A
/// Seller commits as on a full node. A Buyer's Commit locks BTC for a trade
/// it can finish only with the explorer's agreement and with the Seller's
/// lock address watched: it is refused while the explorer does not answer
/// or the light wallet does not take the address. A full node is asked
/// nothing.
pub async fn ready_to_commit(
    node: &dyn NodeRpc,
    explorer: Option<&dyn LockExplorer>,
    role: Role,
    terms: &Terms,
) -> Option<&'static str> {
    if !node.light_wallet() || role == Role::Seller {
        return None;
    }
    if let Some(r) = explorer_refusal(explorer).await {
        return Some(r);
    }
    match ensure_watched(node, terms).await {
        Ok(_) => None,
        Err(_) => Some(NEEDS_LIGHT_LOCK_NOT_WATCHED),
    }
}

/// What [`spend_alarm`] found for a trade.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpendAlarm {
    /// Node and explorer show the same mined transactions on the lock
    /// address, or the alarm cannot be judged (no explorer, no answer).
    Quiet,
    /// A mined transaction only the explorer shows: the node was asked to
    /// reread (or will be, once the thirty minutes since the last one are
    /// over).
    Rereading,
    /// Still missing after a reread: the trade needs the Seller.
    Raised,
}

/// R9, the Seller's spend alarm. While the Seller's HNS lock waits for its
/// spend (the caller asks only then), the explorer's transactions on the lock
/// address that are at least two blocks deep (by the explorer's own count,
/// so a node a block behind raises nothing) are compared with the light
/// wallet's: one the wallet does not have in a block is a spend the node has
/// not received (the Buyer's reveal kept from it). The node then rereads
/// from below the trade start, at most once in [`REREAD_EVERY_SECS`]. The
/// alarm is raised only after that reread: once the node is back at the tip
/// it had when the reread was asked and its wallets have read up to it, or,
/// for a node that does not come back (kept from its peers),
/// [`ALARM_GRACE_SECS`] after it was asked. A silent explorer raises
/// nothing.
#[allow(clippy::too_many_arguments)]
pub async fn spend_alarm(
    conn: &rusqlite::Connection,
    profile_id: &str,
    network: Network,
    node: &dyn NodeRpc,
    explorer: Option<&dyn LockExplorer>,
    trade_id: &str,
    terms: &Terms,
    now: u64,
) -> Result<SpendAlarm, AppError> {
    use crate::exchange_io::store;
    let Some(explorer) = explorer else {
        return Ok(SpendAlarm::Quiet);
    };
    let address = hns_htlc::lock_address(network, &terms.hns_params()?)?;
    // No answer: no alarm, and nothing else waits for one.
    let Ok(listed) = explorer.address_txs(&address).await else {
        return Ok(SpendAlarm::Quiet);
    };
    let mut missing = false;
    for (txid, height, confirmations) in listed {
        if height >= 0 && confirmations >= 2 && !mined_here(node, &txid).await {
            missing = true;
            break;
        }
    }
    let marks = store::light_marks(conn, profile_id, trade_id)?;
    if !missing {
        if marks.alarm_reread_at.is_some() {
            store::set_light_alarm(conn, profile_id, trade_id, None)?;
        }
        return Ok(SpendAlarm::Quiet);
    }
    if let Some(asked) = marks.alarm_reread_at {
        let back = now > asked && reread_done(conn, network, node).await;
        return Ok(if back || now >= asked.saturating_add(ALARM_GRACE_SECS) {
            SpendAlarm::Raised
        } else {
            SpendAlarm::Rereading
        });
    }
    if !reread_due(conn, network, now)? {
        return Ok(SpendAlarm::Rereading);
    }
    let tip = node.get_blockchain_info().await?.blocks;
    record_reread(conn, network, tip, now)?;
    node.light_reread(reread_height(tip, terms.start, now))
        .await?;
    store::set_light_alarm(conn, profile_id, trade_id, Some(now))?;
    Ok(SpendAlarm::Rereading)
}

/// Whether the node is back from the last reread asked for the exchange: at
/// the tip it had when it was asked, its wallets read up to its own tip.
async fn reread_done(conn: &rusqlite::Connection, network: Network, node: &dyn NodeRpc) -> bool {
    let asked_at_tip = crate::db::queries::get_settings(conn)
        .ok()
        .and_then(|s| s.get(&reread_tip_key(network)).cloned())
        .and_then(|v| v.parse::<i64>().ok())
        // No record: nothing to wait for.
        .unwrap_or(0);
    let Ok(info) = node.get_blockchain_info().await else {
        return false;
    };
    info.blocks >= asked_at_tip
        && node
            .light_wallet_height()
            .await
            .is_ok_and(|h| h >= info.blocks)
}

/// End the spend alarm of a trade whose lock no longer waits for its spend.
pub fn clear_spend_alarm(
    conn: &rusqlite::Connection,
    profile_id: &str,
    trade_id: &str,
) -> Result<(), AppError> {
    use crate::exchange_io::store;
    if store::light_marks(conn, profile_id, trade_id)?
        .alarm_reread_at
        .is_some()
    {
        store::set_light_alarm(conn, profile_id, trade_id, None)?;
    }
    Ok(())
}
