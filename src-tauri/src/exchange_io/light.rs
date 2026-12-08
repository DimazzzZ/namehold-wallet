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
    NEEDS_LIGHT_BUYER_EXPLORER, NEEDS_LIGHT_FIRST_SYNC, NEEDS_LIGHT_NODE_SYNCED,
    NEEDS_LIGHT_WALLET_BEHIND,
};
use crate::noncustodial::exchange::engine::Role;
use crate::noncustodial::exchange::hns_htlc;
use crate::noncustodial::exchange::terms::Terms;
use crate::noncustodial::network::Network;
use crate::noncustodial::node_rpc::NodeRpc;
use crate::noncustodial::spv_wallet::LIGHT_FILTER_SETTLE;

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
/// what the chain holds, and an absence read from it would mean nothing.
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
    let rescanned = settings
        .get(&crate::noncustodial::spv_wallet::light_rescanned_key(
            profile_id,
        ))
        .is_some_and(|v| v == "1");
    if !rescanned {
        return Some(NEEDS_LIGHT_FIRST_SYNC);
    }
    let Ok(info) = node.get_blockchain_info().await else {
        return Some(NEEDS_LIGHT_NODE_SYNCED);
    };
    if !info.is_current(network.as_str(), now) {
        return Some(NEEDS_LIGHT_NODE_SYNCED);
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
    u32::try_from(h).unwrap_or(u32::MAX)
}

/// What [`prepare_step`] did.
#[derive(Debug, Default)]
pub struct Prepared {
    /// The node was asked to reread the chain: until it is done, what it
    /// shows is not the chain, so this step reads nothing of HNS.
    pub reread: bool,
    pub errors: Vec<String>,
}

/// Before a light-mode step (R4): the lock address of every open trade with
/// terms is in the light wallet. One that is not recorded as watched, or
/// that had to be added again, was not followed for some time, and a block
/// of that time may hold its lock or its spend: the node rereads the chain
/// from below the trade start, once per trade. Terms are kept only once
/// their address is watched (R3), so this happens only after a switch to
/// light mode in mid-trade or a light wallet made again.
pub async fn prepare_step(
    conn: &rusqlite::Connection,
    profile_id: &str,
    network: Network,
    node: &dyn NodeRpc,
    now: u64,
) -> Result<Prepared, AppError> {
    use crate::exchange_io::store;
    let mut out = Prepared::default();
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
        store::mark_light_watched(conn, profile_id, &t.trade_id, now)?;
        let late = watch == Watch::Added || marks.watched_at.is_none();
        if !late || marks.reread_at.is_some() {
            continue;
        }
        let tip = node.get_blockchain_info().await?.blocks;
        node.light_reread(reread_height(tip, terms.start, now))
            .await?;
        store::mark_light_reread(conn, profile_id, &t.trade_id, now)?;
        out.reread = true;
    }
    Ok(out)
}

/// Why this party's Commit is refused in light mode, or `None` (R5). A
/// Seller commits as on a full node. A Buyer reveals the secret on the word
/// of its node, and in light mode that word needs the explorer's agreement
/// (R7), which this version does not have yet: its Commit is refused, so no
/// BTC is locked for a trade that could not be finished. A full node is
/// asked nothing.
pub async fn ready_to_commit(
    node: &dyn NodeRpc,
    role: Role,
    _terms: &Terms,
) -> Option<&'static str> {
    if !node.light_wallet() {
        return None;
    }
    match role {
        Role::Seller => None,
        Role::Buyer => Some(NEEDS_LIGHT_BUYER_EXPLORER),
    }
}
