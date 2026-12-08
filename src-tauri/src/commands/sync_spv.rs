//! SPV-mode sync step.
//!
//! In SPV mode, hsd runs with `--spv` (no `--index-address`), so the
//! `GET /coin/address/:addr` endpoint is unavailable. SPV mode is **read-only**:
//! balance, names, and DNS records come from the explorer; sending is blocked
//! by the write-capability check (see `get_write_capability` in `tx.rs`).
//!
//! **Important limitation**: The explorer does NOT expose individual UTXOs —
//! only aggregate balance. Therefore, this step does NOT populate the UTXO
//! cache. This is by design: since sending is blocked in SPV mode, individual
//! UTXOs are not needed. The explorer provides balance display directly.
//!
//! Steps 2+3 (repair + discover) use the explorer path, which is the default
//! when `node_authoritative == false` in `run_sync_steps`. Before them,
//! `run_sync_steps` grows the address window from the explorer
//! (`sync::explorer_window_step`): hsd serves no address history in SPV mode.
//!
//! This is the SPV counterpart to `sync_node_step` in `sync.rs`.

use crate::db::queries;
use crate::noncustodial::rpc::NodeRpcClient;
use crate::providers::explorer_client_from_settings;

use super::sync::open_conn;

/// SPV-specific sync step.
///
/// In SPV mode, the explorer is the primary data source for balance and names.
/// This step confirms the SPV node is reachable, checks explorer health,
/// and updates the sync cursor. Does NOT populate the UTXO cache because
/// the explorer doesn't expose individual UTXOs (only aggregate balance).
///
/// Since sending is blocked in SPV mode (write-capability check), individual
/// UTXOs are not needed — the explorer provides balance display directly.
///
/// Steps 2+3 (repair + discover) use the explorer path, which is the default
/// when `node_authoritative == false` in `run_sync_steps`.
///
/// Returns `true` if the sync completed successfully.
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn sync_spv_step(db_path: &str, profile_id: &str) -> bool {
    let conn = match open_conn(db_path) {
        Ok(c) => c,
        Err(_) => return false,
    };
    let settings = match queries::get_settings(&conn) {
        Ok(s) => s,
        // COVERAGE: untestable without corrupting the DB between open_conn
        // and get_settings — no seam exists to inject a failure here.
        Err(_) => return false, // lcov-excl-line
    };
    // G2: resolve the profile's network (before dropping the connection) to
    // gate the explorer availability below. A network that cannot be read is
    // unknown, not mainnet — an SPV step that guessed would show the user a
    // mainnet balance for a wallet that is not on mainnet.
    let Some(network) =
        crate::commands::active_profile::profile_network_opt_from_conn(&conn, profile_id)
    else {
        eprintln!("sync_spv_step: profile {profile_id} has no readable network");
        return false;
    };
    // Verify the SPV node is reachable. Resolve the profile's effective node
    // config (per-profile override -> global -> default) rather than reading
    // global settings directly for the node endpoint. The explorer factory
    // below still uses global `settings` — explorer URLs are not part of the
    // ADR-001 node-config tuple.
    // Note: SPV mode is read-only. Sending is blocked by write-capability check.
    // Individual UTXOs are not tracked (explorer provides balance display).
    let client = match NodeRpcClient::for_profile(&conn, profile_id) {
        Ok(c) => c,
        Err(_) => return false,
    };
    drop(conn);

    let height = match client.get_blockchain_info().await {
        Ok(info) => info.blocks,
        Err(e) => {
            eprintln!("sync_spv_step: SPV node not reachable: {e}");
            return false;
        }
    };

    // Check explorer health (non-blocking, just logs warnings).
    // This helps diagnose explorer connectivity issues early.
    if let Some(explorer) = explorer_client_from_settings(&settings, network) {
        if let Err(e) = explorer.health().await {
            eprintln!("sync_spv_step: explorer health check failed: {e}");
            // Continue anyway — explorer might be temporarily down, and
            // the repair/discover steps will handle individual request failures.
        }
    } else {
        eprintln!("sync_spv_step: explorer unavailable for this network");
        // Continue anyway — the node is the primary source in SPV mode.
    }

    // Update the sync cursor to the current height.
    // We don't populate UTXOs (explorer handles balance display),
    // but advancing the cursor keeps the sync state consistent.
    let conn = match open_conn(db_path) {
        Ok(c) => c,
        // COVERAGE: untestable — requires the DB file to vanish between the
        // first open_conn (which succeeded) and this second open_conn (TOCTOU).
        Err(_) => return false, // lcov-excl-line
    };
    if let Err(e) = crate::noncustodial::sync::set_sync_cursor(&conn, profile_id, height) {
        eprintln!("sync_spv_step: failed to update sync cursor: {e}");
    }

    eprintln!(
        "sync_spv_step: SPV sync complete for profile {} at height {}",
        profile_id, height
    );
    true
}

/// How long a new light-mode wallet's filter takes to reach the SPV node's
/// peers, with room to spare over hsd's 100 ms.
pub(crate) const LIGHT_FILTER_SETTLE: std::time::Duration = std::time::Duration::from_secs(1);

/// What the light-mode wallet step found (spec 2026-12-07 R3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LightWallet {
    /// The profile's watch-only wallet was already on the node.
    Ready,
    /// It was just made, and the node rescans from genesis to fill it.
    Created,
}

/// Make sure the profile's watch-only wallet exists on its own SPV node.
/// `None` when the profile's node is not light mode's (an SPV node on another
/// machine, or a full node). A new wallet starts empty, so the node rescans
/// from height 0: the app does not know when the wallet first received coins.
pub async fn ensure_light_wallet(
    db_path: &str,
    profile_id: &str,
) -> Result<Option<LightWallet>, crate::error::AppError> {
    let (client, xpub, rescanned) = {
        let conn = open_conn(db_path)?;
        let client = NodeRpcClient::for_profile(&conn, profile_id)?;
        let profile = queries::get_wallet_profile(&conn, profile_id)?.ok_or_else(|| {
            crate::error::AppError::NotFound(format!("wallet profile {profile_id}"))
        })?;
        let network = crate::noncustodial::network::Network::from_str_opt(&profile.network)
            .ok_or_else(|| {
                crate::error::AppError::InvalidInput(format!("unknown network {}", profile.network))
            })?;
        let rescanned = queries::get_settings(&conn)?
            .get(&light_rescanned_key(profile_id))
            .is_some_and(|v| v == "1");
        (client, (network, profile.account_xpub), rescanned)
    };
    let Some(wallet) = client.spv_wallet() else {
        return Ok(None);
    };
    let (network, xpub) = xpub;
    let key = crate::noncustodial::spv_wallet::hsd_account_key(network, &xpub)?;
    if wallet.exists().await? {
        // Its coins would be another key's, read as this wallet's balance.
        if wallet.account_key().await?.as_deref() != Some(key.as_str()) {
            return Err(crate::error::AppError::InvalidInput(format!(
                "the SPV node's wallet {} follows another key than this wallet",
                wallet.id()
            )));
        }
        if rescanned {
            return Ok(Some(LightWallet::Ready));
        }
        // Made by an earlier sync whose rescan did not go through: without
        // it the wallet holds none of the coins mined before it was made.
    } else {
        wallet.create_watch(&key).await?;
        // hsd sends the grown filter to its peers 100 ms after the wallet is
        // made (net/pool.js `queueFilterLoad`); a rescan before that downloads
        // every block under the old filter and finds none of this wallet's
        // coins.
        tokio::time::sleep(LIGHT_FILTER_SETTLE).await;
    }
    wallet.rescan(0).await?;
    let conn = open_conn(db_path)?;
    queries::set_setting(&conn, &light_rescanned_key(profile_id), "1")?;
    Ok(Some(LightWallet::Created))
}

/// The setting that records a profile's light-mode wallet was rescanned from
/// genesis, written only once hsd took the rescan.
pub fn light_rescanned_key(profile_id: &str) -> String {
    format!("light_wallet_rescanned.{profile_id}")
}
