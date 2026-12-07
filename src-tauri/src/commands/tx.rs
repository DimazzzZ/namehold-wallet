//! Draft-based transaction commands: sync, build, sign, broadcast.
//!
//! The write path is split into three stages so the frontend can show a
//! confirmation before any key material is touched:
//!   1. `build_send_hns_draft` — coin selection + fee/change preview, persisted
//!      as a `draft` row. Requires NO unlock.
//!   2. `sign_tx_draft` — materializes and signs the tx from the unlocked
//!      signer session. Requires unlock.
//!
//! COVERAGE: 86.25% line / 82.02% region — practical ceiling ~91%. Remaining
//! misses are structurally untestable: `sign_via_ledger` + its
//! `output_names_from_pairs` helper (~75+ lines, real Ledger HID device) and
//! the `sign_tx_draft` / `sign_tx_draft_confirmed<Wry>` monomorphizations
//! (~40 lines, cannot instantiate concrete `AppHandle<Wry>` under
//! `MockRuntime`). The `MockRuntime` instantiation of `sign_tx_draft_confirmed`
//! IS covered. Covenant signing (`sign_via_hot_session` non-send_hns branch +
//! `sign_tx_draft_inner`) is covered without a live node via
//! `sign_covenant_open_draft_via_hot_session` (builds+signs a mocked OPEN
//! covenant draft). Test harness in `src/tests/tx_lifecycle_tests.rs`:
//! `seeded_conn` + `app_with` + `unlock` + mockito.
//!   3. `broadcast_tx_draft` — sends the signed hex via node RPC.
//!
//! Plain HNS sends only (covenant/name actions are a later milestone).

use rand::RngCore;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, Runtime, State};

use crate::commands::draft_ctx::active_profile;
use crate::commands::draft_ctx::LockSend;
use crate::commands::secure_prompt::{prompt_secure, SecurePromptRequest};
use crate::db;
use crate::db::queries::DraftStatus;
use crate::error::AppError;
use crate::noncustodial::network::Network;
use crate::noncustodial::review::{self, BidOnRecord, DraftClaims};
use crate::noncustodial::rosen::ROSEN_BRIDGE_ACTION;
use crate::noncustodial::rpc::{cross_network_refusal, ChainSource, NodeRpcClient};
use crate::noncustodial::send;
use crate::noncustodial::session::session_ttl_ms;
use crate::noncustodial::shakedex::purchase::{
    PurchaseFinalizeSummary, PurchaseSummary, PURCHASE_ACTION, PURCHASE_FINALIZE_ACTION,
};
use crate::noncustodial::shakedex::sell::{LOCK_ACTION, LOCK_FINALIZE_ACTION};
use crate::noncustodial::speed_up::{SpeedUpSummary, SPEED_UP_ACTION};
use crate::noncustodial::tx_evidence::{
    chain_evidence_with_client, node_has_tx_index_with_client, taken_by_node_with_client,
    ChainEvidence, Taken, NOT_TAKEN,
};
use crate::noncustodial::types::{doos_to_hns_string, BroadcastResult, TxDraftSummary, TxSummary};
use crate::noncustodial::{derivation, sync};
use crate::AppState;

/// Build parameters persisted in `signing_inputs_json`, replayed at sign time so
/// the signed transaction matches the previewed intent.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct SendBuildParams {
    to_address: String,
    amount_doos: u64,
    change_address: String,
    rate_per_byte: u64,
    account: u32,
    network: String,
    /// "Send Max": ignore `amount_doos`, sweep all coins, output = inputTotal−fee.
    #[serde(default)]
    max: bool,
}

fn random_id() -> String {
    let mut bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// Derive the change address (branch 1, index 0) for a profile from its xpub.
fn change_address(network: Network, account_xpub: &str) -> Result<String, AppError> {
    let xpub = crate::noncustodial::hd::ExtendedPubKey::from_xpub(network, account_xpub)?;
    let derived = derivation::derive_one(network, &xpub, derivation::BRANCH_CHANGE, 0)?;
    Ok(derived.address)
}

/// Compute the TxSummary for a send_hns draft after signing.
/// Extracted for testability and to ensure fee/change calculations are consistent.
///
/// * `plan` — the signed plan (contains inputs, outputs, change_output_index).
/// * `unsigned_txid` — the txid of the unsigned tx (for display).
/// * `to_address` — the recipient address (for display).
///
/// Returns the summary or an error if change_output_index is invalid.
fn compute_send_summary(
    plan: &crate::noncustodial::actions::DraftPlan,
    unsigned_txid: String,
    to_address: String,
) -> Result<TxSummary, AppError> {
    let input_total: u64 = plan.inputs.iter().map(|i| i.value).sum();
    let output_total: u64 = plan.outputs.iter().map(|o| o.value).sum();

    // M2: Use checked_sub to catch corrupted drafts with inverted amounts.
    let fee = input_total.checked_sub(output_total).ok_or_else(|| {
        AppError::Other(
            "send plan: output_total exceeds input_total (corrupted draft?)".to_string(),
        )
    })?;

    // M1: Use plan.change_output_index instead of hardcoded [1].
    // This is critical for finalize-with-payment plans where change is at index 2.
    let change = plan
        .change_output_index
        .and_then(|idx| plan.outputs.get(idx).map(|o| o.value))
        .unwrap_or(0);

    Ok(TxSummary {
        action: "send_hns".to_string(),
        send_total_doos: (output_total - change) as i64,
        fee_doos: fee as i64,
        change_doos: change as i64,
        input_total_doos: input_total as i64,
        num_inputs: plan.inputs.len() as i64,
        recipient_address: Some(to_address),
        txid: Some(unsigned_txid),
        warnings: Vec::new(),
    })
}

/// Build the read-only detail rows shown in the secure confirmation window for
/// a draft. Rows are `{ "label": ..., "value": ... }`; the window renders them
/// verbatim so the user confirms the real on-chain intent, not whatever the
/// (possibly compromised) main webview claims. A draft whose summary cannot
/// be read is refused: the window must not show a fee or a price as zero.
///
/// A bid's value cannot be shown without the wallet's record of it, so this
/// form refuses a BID; signing reads the record through
/// [`confirm_details_with`].
pub(crate) fn confirm_details_for_draft(
    draft: &db::queries::TxDraftRow,
) -> Result<serde_json::Value, AppError> {
    confirm_details_with(draft, &|_| None, &|_| None)
}

/// [`confirm_details_for_draft`], with `bids` answering the wallet's record
/// of the bid whose blind is the given hex, and `bridges` the record of the
/// Rosen bridge draft of the given id.
pub(crate) fn confirm_details_with(
    draft: &db::queries::TxDraftRow,
    bids: &dyn Fn(&str) -> Option<BidOnRecord>,
    bridges: &dyn Fn(&str) -> Option<db::queries::RosenBridgeRow>,
) -> Result<serde_json::Value, AppError> {
    if draft.action == ROSEN_BRIDGE_ACTION {
        let rec = bridges(&draft.id).ok_or_else(|| {
            AppError::Other("corrupted draft: a bridge without its record".into())
        })?;
        return crate::commands::rosen::confirm_details_for_bridge(draft, &rec);
    }
    if draft.action == PURCHASE_ACTION {
        return Ok(confirm_details_for_purchase(&read_summary(
            &draft.summary_json,
        )?));
    }
    if draft.action == PURCHASE_FINALIZE_ACTION {
        return Ok(confirm_details_for_purchase_finalize(&read_summary(
            &draft.summary_json,
        )?));
    }
    if draft.action == SPEED_UP_ACTION {
        return Ok(confirm_details_for_speed_up(&read_summary(
            &draft.summary_json,
        )?));
    }
    if draft.action == "send_hns" {
        return confirm_details_for_send(draft);
    }
    confirm_details_for_name_action(draft, bids)
}

/// Rows for a plain send. Its recipient, amount and fee come from the
/// summary written beside the plan at build time; signing refuses unless the
/// transaction it signs has the txid shown here (`ensure_reviewed`), which
/// commits to every input and output, so the rows are those of the
/// transaction signed.
fn confirm_details_for_send(
    draft: &db::queries::TxDraftRow,
) -> Result<serde_json::Value, AppError> {
    let summary: TxSummary = read_summary(&draft.summary_json)?;
    let params: SendBuildParams = serde_json::from_str(&draft.signing_inputs_json)
        .map_err(|e| AppError::Other(format!("corrupted draft: unreadable send plan: {e}")))?;
    let to = summary
        .recipient_address
        .as_deref()
        .ok_or_else(|| AppError::Other("corrupted draft: a send without its recipient".into()))?;
    let txid = summary
        .txid
        .as_deref()
        .ok_or_else(|| AppError::Other("corrupted draft: a send without its txid".into()))?;
    let mut rows: Vec<serde_json::Value> = vec![
        serde_json::json!({ "label": "Action", "value": "Send HNS" }),
        serde_json::json!({ "label": "To", "value": to }),
        serde_json::json!({
            "label": "Amount",
            "value": doos_to_hns_string(summary.send_total_doos),
        }),
        serde_json::json!({
            "label": "Fee",
            "value": doos_to_hns_string(summary.fee_doos),
        }),
        serde_json::json!({
            "label": "Total leaving this wallet",
            "value": doos_to_hns_string(
                i128::from(summary.send_total_doos) + i128::from(summary.fee_doos)
            ),
        }),
        serde_json::json!({ "label": "Txid", "value": txid }),
    ];
    if params.max {
        rows.push(serde_json::json!({
            "label": "Warning",
            "value": format!(
                "This sends everything this wallet can spend: all {} of its coins, less the fee.",
                summary.num_inputs
            ),
        }));
    }
    push_warning_rows(&mut rows, &summary.warnings);
    Ok(serde_json::json!({ "rows": rows }))
}

/// What a name action's summary says about itself (`draft_ctx::ActionSummary`
/// as written), read for the rows the plan alone cannot give: the spelling of
/// its names, the recipient it was built for and its warnings.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NameActionClaims {
    #[serde(default)]
    name: String,
    #[serde(default)]
    name_list: Option<Vec<String>>,
    #[serde(default)]
    recipient_address: Option<String>,
    txid: String,
    #[serde(default)]
    warnings: Vec<String>,
}

impl NameActionClaims {
    fn names(&self) -> Vec<String> {
        match &self.name_list {
            Some(list) if !list.is_empty() => list.clone(),
            _ => vec![self.name.clone()],
        }
    }
}

/// Rows for a name action (and a Shakedex lock, cancel or their finalize),
/// computed from the plan that is signed (`noncustodial::review`). A REVOKE
/// also asks the user to type the name (`confirmText`).
fn confirm_details_for_name_action(
    draft: &db::queries::TxDraftRow,
    bids: &dyn Fn(&str) -> Option<BidOnRecord>,
) -> Result<serde_json::Value, AppError> {
    let claims: NameActionClaims = read_summary(&draft.summary_json)?;
    let plan: crate::noncustodial::actions::DraftPlan =
        serde_json::from_str(&draft.signing_inputs_json)
            .map_err(|e| AppError::Other(format!("corrupted draft: unreadable plan: {e}")))?;
    let names = claims.names();
    let rows = review::covenant_rows(
        &DraftClaims {
            action: &draft.action,
            names: &names,
            recipient: claims.recipient_address.as_deref(),
            summary_txid: Some(&claims.txid),
            warnings: &claims.warnings,
        },
        &plan,
        bids,
    )?;
    let rows: Vec<serde_json::Value> = rows
        .into_iter()
        .map(|r| serde_json::json!({ "label": r.label, "value": r.value }))
        .collect();
    let mut details = serde_json::json!({ "rows": rows });
    if draft.action == "revoke" {
        details["confirmText"] = serde_json::json!(names[0]);
    }
    Ok(details)
}

/// The name a REVOKE asks the user to type before it is signed, `None` for
/// any other draft.
fn typed_confirmation(details: &serde_json::Value) -> Option<&str> {
    details.get("confirmText").and_then(|v| v.as_str())
}

/// A draft's summary as the type `T` it was stored as (a plain `TxSummary`
/// or a Shakedex one), or a "corrupted draft" refusal.
fn read_summary<T: serde::de::DeserializeOwned>(summary_json: &str) -> Result<T, AppError> {
    serde_json::from_str(summary_json)
        .map_err(|e| AppError::Other(format!("corrupted draft: unreadable summary: {e}")))
}

/// Confirmation rows for a Shakedex purchase (R10): what goes to the seller,
/// to the market and to the network, and the total. The lock coin's value is
/// the name's own and comes back in the TRANSFER output, so it is never shown
/// as money spent.
fn confirm_details_for_purchase(s: &PurchaseSummary) -> serde_json::Value {
    let mut rows = vec![
        serde_json::json!({ "label": "Action", "value": "Purchase" }),
        serde_json::json!({ "label": "Name", "value": s.name }),
        serde_json::json!({ "label": "Price (to seller)", "value": doos_to_hns_string(s.price_doos) }),
    ];
    if s.market_fee_doos > 0 {
        let fee = doos_to_hns_string(s.market_fee_doos);
        let value = match crate::noncustodial::shakedex::purchase::fee_percent_text(
            s.market_fee_doos,
            s.price_doos,
        ) {
            Some(percent) => format!("{fee} ({percent} of the price)"),
            None => fee,
        };
        rows.push(serde_json::json!({ "label": "Market fee", "value": value }));
        if let Some(addr) = &s.market_fee_address {
            rows.push(serde_json::json!({ "label": "Market fee to", "value": addr }));
        }
    }
    rows.push(serde_json::json!({
        "label": "Network fee",
        "value": doos_to_hns_string(s.fee_doos),
    }));
    rows.push(serde_json::json!({
        "label": "Total",
        "value": doos_to_hns_string(s.total_doos),
    }));
    rows.push(serde_json::json!({ "label": "Paid to", "value": s.payment_address }));
    rows.push(serde_json::json!({
        "label": "Name becomes yours",
        "value": s.finalize_wait,
    }));
    rows.push(serde_json::json!({ "label": "Txid", "value": s.txid }));
    push_warning_rows(&mut rows, &s.warnings);
    serde_json::json!({ "rows": rows })
}

/// The parent's mempool deadline as the confirmation states it, in UTC.
pub(crate) fn deadline_text(unix_secs: i64) -> String {
    chrono::DateTime::from_timestamp(unix_secs, 0)
        .map(|t| t.format("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_else(|| format!("{unix_secs} (unix time)"))
}

/// Confirmation rows for a Speed up child (spec 2026-10-21 R11): what the
/// child pays, the package rate before and after against the target and its
/// source, that only the network is paid, that the original keeps its
/// transaction id, and that its mempool deadline does not move. Every number
/// is the build's own.
fn confirm_details_for_speed_up(s: &SpeedUpSummary) -> serde_json::Value {
    use crate::noncustodial::speed_up::rate_text;
    let paid_to = if s.parent_is_purchase {
        "The network only: nobody else is paid. The seller's price and the purchase itself are unchanged."
    } else {
        "The network only: nobody else is paid."
    };
    let mut rows = vec![
        serde_json::json!({ "label": "Action", "value": "Speed up" }),
        serde_json::json!({ "label": "Speeds up", "value": s.parent_txid }),
        serde_json::json!({ "label": "Fee", "value": doos_to_hns_string(s.fee_doos) }),
        serde_json::json!({
            "label": "Fee rate",
            "value": format!(
                "{} now, {} with this fee (target {} doos/vB, {})",
                rate_text(s.package_rate_before),
                rate_text(s.package_rate_after),
                s.target_rate_per_vbyte,
                s.target_source.text()
            ),
        }),
        serde_json::json!({ "label": "Paid to", "value": paid_to }),
        serde_json::json!({
            "label": "Back to your wallet",
            "value": doos_to_hns_string(s.change_doos),
        }),
        serde_json::json!({
            "label": "Original transaction",
            "value": "It keeps its transaction id.",
        }),
        serde_json::json!({
            "label": "Deadline",
            "value": format!(
                "Speeding up does not extend the 72 hours your node keeps the original transaction: if it is not mined by {}, both are dropped and nothing is paid by either.",
                deadline_text(s.expires_at)
            ),
        }),
        serde_json::json!({ "label": "Txid", "value": s.txid }),
    ];
    push_warning_rows(&mut rows, &s.warnings);
    serde_json::json!({ "rows": rows })
}

/// Says so when a plain send pays an address this wallet has never sent to and
/// that is not its own: a pasted or look-alike address is seen here last.
fn warn_of_a_first_send(
    conn: &rusqlite::Connection,
    draft: &db::queries::TxDraftRow,
    details: &mut serde_json::Value,
) -> Result<(), AppError> {
    if draft.action != "send_hns" {
        return Ok(());
    }
    let summary: TxSummary = read_summary(&draft.summary_json)?;
    let Some(to) = summary.recipient_address.as_deref() else {
        return Ok(());
    };
    if db::queries::has_paid_or_owns_address(conn, &draft.wallet_profile_id, to, &draft.id)? {
        return Ok(());
    }
    if let Some(rows) = details["rows"].as_array_mut() {
        rows.push(serde_json::json!({
            "label": "Warning",
            "value": "This wallet has never sent to this address. Compare it with the source \
                      character by character: a send cannot be undone.",
        }));
    }
    Ok(())
}

/// One "Warning" row per warning.
fn push_warning_rows(rows: &mut Vec<serde_json::Value>, warnings: &[String]) {
    for w in warnings {
        rows.push(serde_json::json!({ "label": "Warning", "value": w }));
    }
}

/// Confirmation rows for finalizing a purchased name out of the lock (R14).
/// The TRANSFER coin's value is the name's own and comes back in the FINALIZE
/// output, so only the network fee is money spent.
fn confirm_details_for_purchase_finalize(s: &PurchaseFinalizeSummary) -> serde_json::Value {
    let mut rows = vec![
        serde_json::json!({ "label": "Finalize purchased name", "value": s.name }),
        serde_json::json!({
            "label": "Network fee",
            "value": doos_to_hns_string(s.fee_doos),
        }),
    ];
    push_warning_rows(&mut rows, &s.warnings);
    serde_json::json!({ "rows": rows })
}

/// Resolve the fee rate (doos/byte): explicit override, else ask the node's
/// `fee_rate_doos_per_kvb` setting (in doos per 1000 vbytes; divide by 1000
/// to get doos/byte, floored at the relay-minimum), else the node's
/// `estimatesmartfee`, else the fixed relay-floor default. Never errors.
#[cfg_attr(coverage_nightly, coverage(off))]
/// The fee rate a send is built at, refused above
/// [`send::MAX_FEE_RATE_PER_BYTE`] whichever source gave it: the caller's
/// argument, the setting, or the node's estimate.
pub(crate) async fn resolve_fee_rate(
    state: &State<'_, AppState>,
    fee_rate: Option<u64>,
) -> Result<u64, AppError> {
    send::checked_fee_rate(resolve_fee_rate_unchecked(state, fee_rate).await)
}

async fn resolve_fee_rate_unchecked(state: &State<'_, AppState>, fee_rate: Option<u64>) -> u64 {
    if let Some(r) = fee_rate {
        return r;
    }
    let settings = {
        match state.db.lock() {
            Ok(conn) => db::queries::get_settings(&conn).ok(),
            Err(_) => None,
        }
    };
    let profile_id = match state.db.lock() {
        Ok(conn) => db::queries::get_active_profile_id(&conn)
            .ok()
            .filter(|id| !id.is_empty()),
        Err(_) => None,
    };
    match settings {
        Some(s) => {
            // 1) Explicit user setting wins: convert doos/kvB → doos/byte and
            //    floor at the relay minimum. This mirrors names::fee_rate() so
            //    the send flow and the covenant flows use the same knob.
            if let Some(kvb) = s
                .get("fee_rate_doos_per_kvb")
                .and_then(|v| v.parse::<u64>().ok())
            {
                return (kvb / 1000).max(send::MIN_FEE_RATE_PER_BYTE);
            }
            // 2) Ask the node for an estimate — same behavior as before.
            // Per-profile node override routing (ADR-001): if an active profile
            // exists, use its effective node config; with no profile at all
            // there is no override to honour, so global is the whole answer.
            // A profile whose config will not resolve falls through to the
            // built-in rate rather than to global's node: a fee estimate from
            // another chain's node is worse than no estimate.
            let client = match profile_id.filter(|id| !id.is_empty()) {
                Some(id) => match state.db.lock() {
                    Ok(conn) => NodeRpcClient::for_profile(&conn, &id).ok(),
                    Err(_) => None,
                },
                None => Some(NodeRpcClient::from_settings(&s)),
            };
            match client {
                Some(c) => c
                    .estimate_smart_fee(6)
                    .await
                    .unwrap_or(send::DEFAULT_FEE_RATE_PER_BYTE),
                None => send::DEFAULT_FEE_RATE_PER_BYTE,
            }
        }
        None => send::DEFAULT_FEE_RATE_PER_BYTE,
    }
}

// --- sync ------------------------------------------------------------------

/// Refresh the local chain cache for a profile from the node: scan derived
/// addresses for coins, upsert UTXOs, reconcile spends, advance the cursor.
#[tauri::command]
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn sync_wallet_state(
    state: State<'_, AppState>,
    wallet_profile_id: Option<String>,
) -> Result<serde_json::Value, AppError> {
    // 1. Snapshot addresses + settings under the lock, then release it before
    //    any network I/O.
    let (profile_id, profile_network, addresses, client) = {
        let conn = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
        let profile = match wallet_profile_id {
            Some(id) => db::queries::get_wallet_profile(&conn, &id)?
                .ok_or_else(|| AppError::NotFound(format!("wallet profile {id}")))?,
            None => active_profile(&conn)?,
        };
        let mut addresses = db::queries::get_profile_addresses(&conn, &profile.id)?;
        // Auto-provision derived addresses if none exist yet (e.g., wallet
        // created before the address-derivation step ran, or DB was migrated).
        if addresses.is_empty() {
            let gap = crate::commands::secure_wallet::gap_limit(&db::queries::get_settings(&conn)?);
            if let Ok(network) = derivation::network_from_profile(&profile.network) {
                if let Ok(xpub) = crate::noncustodial::hd::ExtendedPubKey::from_xpub(
                    network,
                    &profile.account_xpub,
                ) {
                    if let Ok(recv) = derivation::ensure_addresses(
                        &conn,
                        &profile.id,
                        0,
                        network,
                        &xpub,
                        derivation::BRANCH_RECEIVE,
                        gap,
                    ) {
                        let _ = derivation::ensure_addresses(
                            &conn,
                            &profile.id,
                            0,
                            network,
                            &xpub,
                            derivation::BRANCH_CHANGE,
                            gap,
                        );
                        addresses = recv.into_iter().map(|d| d.address).collect();
                    }
                }
            }
        }
        // Per-profile node override routing (ADR-001): the sync must use the
        // profile's effective node config (override -> global -> default), not
        // the raw global settings. Build the client while the lock is held so
        // the effective-config resolver can read `profile_settings`.
        let client = NodeRpcClient::for_profile(&conn, &profile.id)?;
        (profile.id, profile.network, addresses, client)
    };

    // Probe the node first. If it's unreachable, that's expected in explorer /
    // read-only mode: balances + names come from the explorer, so this is NOT an
    // error — we just can't refresh spendable UTXOs. Report it softly.
    let height = match client.get_blockchain_info().await {
        Ok(info) => {
            // A node on another chain must not seed this profile's cache. Its
            // height would land in `sync_cursors` — the cursor coin selection
            // reads to decide coinbase maturity — and its `getnameinfo` answers
            // would overwrite `tracked_name_states`. Refuse before any write.
            if crate::noncustodial::network::network_check(
                Some(&profile_network),
                info.chain.as_deref(),
            ) == Some(false)
            {
                return Err(cross_network_refusal(
                    info.chain.as_deref(),
                    &profile_network,
                    &format!("refusing to sync; point the wallet at a {profile_network} node"),
                ));
            }
            // A node behind the tip has not seen the coins above its height:
            // applied, its list would mark them spent.
            if !info.is_current(&profile_network, crate::noncustodial::rpc::unix_now_secs()) {
                return Err(AppError::Rpc(format!(
                    "{}: the wallet's coins were not synced, and nothing was marked spent",
                    crate::commands::sync::node_still_syncing(info.blocks)
                )));
            }
            info.blocks
        }
        Err(_) => {
            return Ok(serde_json::json!({
                "walletProfileId": profile_id,
                "nodeReachable": false,
                "message": "Node not connected. Balances and names are read from the \
                            explorer; start a local node to sync spendable coins and send.",
            }));
        }
    };

    // hsd without `--index-address` lists no coins for any address, and
    // never says so: applied, that empty list would mark every tracked coin
    // spent and report a balance of 0. The tx index is not needed here.
    if !crate::noncustodial::node_rpc::node_indexes(&client)
        .await?
        .address
    {
        return Err(AppError::Rpc(
            crate::noncustodial::node_rpc::NEEDS_ADDRESS_INDEX.into(),
        ));
    }

    // 2. Fetch coins per address (network I/O, no lock held). The URL named in
    // any failure is the one this client resolved through the profile, not the
    // global setting: they differ whenever the profile overrides it, and the
    // global one would send the user to fix a node that was never asked.
    let node_url = client.node_url().to_string();
    let (all_coins, txs) =
        fetch_wallet_coins_and_txs_with_client(&client, &addresses, &node_url).await?;
    // Balances below are split on coinbase maturity, which is per-network.
    let sync_network = derivation::network_from_profile(&profile_network)?;

    // 4. Persist UTXOs + tx cache under the lock.
    let balances = {
        let conn = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
        for coin in &all_coins {
            sync::upsert_utxo(&conn, &profile_id, coin)?;
            if let Some(addr) = &coin.address {
                sync::mark_address_used(&conn, &profile_id, addr, coin.height)?;
            }
        }
        sync::mark_missing_as_spent(&conn, &profile_id, &all_coins)?;
        for (txid, h, raw) in &txs {
            sync::cache_transaction(&conn, &profile_id, txid, *h, None, raw)?;
        }
        sync::set_sync_cursor(&conn, &profile_id, height)?;
        db::queries::update_profile_sync(&conn, &profile_id, height)?;
        sync::compute_balances(&conn, &profile_id, sync_network)?
    };

    // 5. Refresh name states for known names (best-effort; never fails the sync).
    let names_synced = refresh_name_states(&state, &profile_id, &client)
        .await
        .unwrap_or(0);

    Ok(serde_json::json!({
        "walletProfileId": profile_id,
        "nodeReachable": true,
        "height": height,
        "utxoCount": all_coins.len(),
        "txsCached": txs.len(),
        "namesSynced": names_synced,
        "liquidDoos": balances.liquid,
        "nameControlDoos": balances.name_control,
        "nameLockupDoos": balances.name_lockup,
        "immatureDoos": balances.immature,
        "immatureInBlocks": balances.immature_in_blocks,
        "totalDoos": balances.total(),
    }))
}

/// Refresh `tracked_name_states` for a profile from the node. Candidates are the
/// names the wallet already tracks/owns (node-only RPC can't enumerate owned
/// names by address; node-free discovery + the coin scan find new ones). Returns
/// the number of names refreshed.
async fn refresh_name_states(
    state: &State<'_, AppState>,
    profile_id: &str,
    client: &dyn crate::noncustodial::node_rpc::NodeRpc,
) -> Result<usize, AppError> {
    // Only refresh on-chain state for names the wallet already tracks/owns — NOT
    // the whole migration inventory (that could be hundreds of `getnameinfo`
    // calls per sync). Newly-owned names are surfaced by node-free discovery and
    // the coin scan; inventory-vs-chain comparison uses the explorer directly.
    let candidates: Vec<String> = {
        let conn = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
        db::queries::list_tracked_name_names(&conn, profile_id)?
            .into_iter()
            .filter(|n| !n.trim().is_empty())
            .collect()
    };

    let mut fetched: Vec<(String, serde_json::Value)> = Vec::new();
    for name in &candidates {
        if let Ok(info) = client.get_name_info(name).await {
            fetched.push((name.clone(), info));
        }
    }

    {
        let conn = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
        for (name, info) in &fetched {
            sync::upsert_name_state(&conn, profile_id, name, info)?;
        }
    }
    Ok(fetched.len())
}

/// Standalone name-state refresh (also run as part of `sync_wallet_state`).
#[tauri::command]
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn sync_tracked_names(
    state: State<'_, AppState>,
    wallet_profile_id: Option<String>,
) -> Result<serde_json::Value, AppError> {
    let (profile_id, client) = {
        let conn = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
        let id = match wallet_profile_id {
            Some(id) => id,
            None => db::queries::get_active_profile_id(&conn)?,
        };
        if id.is_empty() {
            return Err(AppError::InvalidInput(
                "no active wallet profile".to_string(),
            ));
        }
        // Per-profile node override routing (ADR-001).
        let client = NodeRpcClient::for_profile(&conn, &id)?;
        (id, client)
    };
    let n = refresh_name_states(&state, &profile_id, &client).await?;
    Ok(serde_json::json!({ "walletProfileId": profile_id, "namesSynced": n }))
}

// --- build -----------------------------------------------------------------

/// Build (but do not sign) a plain HNS send. Runs coin selection for an accurate
/// fee/change preview and persists a `draft` row.
#[tauri::command]
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn build_send_hns_draft(
    state: State<'_, AppState>,
    to_address: String,
    value_doos: i64,
    fee_rate: Option<u64>,
    max: Option<bool>,
) -> Result<TxDraftSummary, AppError> {
    let is_max = max.unwrap_or(false);
    if !is_max && value_doos <= 0 {
        return Err(AppError::InvalidInput(
            "amount must be positive".to_string(),
        ));
    }
    let rate = resolve_fee_rate(&state, fee_rate).await?;

    let conn = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
    let profile = active_profile(&conn)?;
    if profile.watch_only {
        return Err(AppError::InvalidInput(
            "active profile is watch-only and cannot send".to_string(),
        ));
    }
    let network = derivation::network_from_profile(&profile.network)?;

    // Validate destination early.
    crate::noncustodial::tx::output_address_from_string(network, &to_address)?;
    refuse_send_to_rosen_lock(&to_address)?;

    let coins = send::load_spendable_coins(&conn, &profile.id, None, network)?;
    // Send Max sweeps all coins (output = inputTotal − fee, no change); otherwise
    // select to cover the requested amount + fee.
    let selection = if is_max {
        send::select_all_coins(&coins, rate)?
    } else {
        send::select_coins(&coins, value_doos as u64, rate).map_err(|e| {
            explain_shortfall(&conn, &profile.id, network, value_doos as u64, &coins, e)
        })?
    };
    let amount = if is_max {
        selection.input_total - selection.fee
    } else {
        value_doos as u64
    };
    let change_addr = change_address(network, &profile.account_xpub)?;

    // Materialize the plan now and record its txid in the build-time summary.
    // Handshake txids hash only the non-witness serialization, so this txid is
    // final regardless of signing method. Signing recomputes the plan fresh
    // (coins may need re-fetching) — comparing its txid against this
    // persisted, build-time value is what actually verifies the signed tx
    // matches what the user previewed, instead of comparing a value against
    // itself.
    let build_time_txid = {
        let plan = send::build_send_plan(
            network,
            profile.account_index as u32,
            &coins,
            &to_address,
            amount,
            &change_addr,
            rate,
            is_max,
        )?;
        crate::noncustodial::actions::rebuild_unsigned(&plan, network)?.txid()
    };

    let summary = TxSummary {
        action: "send_hns".to_string(),
        send_total_doos: amount as i64,
        fee_doos: selection.fee as i64,
        change_doos: selection.change as i64,
        input_total_doos: selection.input_total as i64,
        num_inputs: selection.coins.len() as i64,
        recipient_address: Some(to_address.clone()),
        txid: Some(build_time_txid),
        warnings: Vec::new(),
    };
    let params = SendBuildParams {
        to_address,
        amount_doos: amount,
        change_address: change_addr,
        rate_per_byte: rate,
        account: profile.account_index as u32,
        network: profile.network.clone(),
        max: is_max,
    };

    let id = random_id();
    let reserved_inputs: Vec<(String, u32)> = selection
        .coins
        .iter()
        .map(|c| (c.txid.clone(), c.vout))
        .collect();
    db::queries::insert_tx_draft_reserving_coins(
        &conn,
        &id,
        &profile.id,
        "send_hns",
        "", // unsigned hex is materialized at sign time
        &serde_json::to_string(&params)?,
        &serde_json::to_string(&summary)?,
        &reserved_inputs,
    )?;

    db::queries::get_tx_draft(&conn, &id)?
        .map(|d| d.to_summary())
        .ok_or_else(|| AppError::Other("draft vanished after insert".to_string()))
}

/// Refuses a plain send to one of Rosen's lock addresses: Rosen reads where
/// to bridge from data outputs a plain send does not carry, and has no
/// refund.
pub(crate) fn refuse_send_to_rosen_lock(to_address: &str) -> Result<(), AppError> {
    if crate::noncustodial::rosen::is_rosen_lock(to_address) {
        return Err(AppError::InvalidInput(
            "This is Rosen Bridge's address. A plain send there cannot be bridged and would \
             likely be lost. Use Bridge HNS on the Exchange page."
                .into(),
        ));
    }
    Ok(())
}

/// Preview the fee/change for a prospective send without persisting a draft.
#[tauri::command]
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn estimate_tx_draft_fee(
    state: State<'_, AppState>,
    value_doos: i64,
    fee_rate: Option<u64>,
    max: Option<bool>,
) -> Result<serde_json::Value, AppError> {
    // Send's Max: the amount a sweep of every spendable coin would send
    // (`maxSendDoos`, input total minus fee, no change), the same selection
    // `build_send_hns_draft` makes with `max`, without building a draft (a
    // draft reserves its coins). The form shows it for the user to adjust.
    if max.unwrap_or(false) {
        let rate = resolve_fee_rate(&state, fee_rate).await?;
        let conn = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
        let profile = active_profile(&conn)?;
        let network = derivation::network_from_profile(&profile.network)?;
        let coins = send::load_spendable_coins(&conn, &profile.id, None, network)?;
        let selection = send::select_all_coins(&coins, rate)?;
        return Ok(serde_json::json!({
            "feeDoos": selection.fee,
            "changeDoos": 0,
            "inputTotalDoos": selection.input_total,
            "numInputs": selection.coins.len(),
            "maxSendDoos": selection.input_total - selection.fee,
        }));
    }
    if value_doos <= 0 {
        return Err(AppError::InvalidInput(
            "amount must be positive".to_string(),
        ));
    }
    let rate = resolve_fee_rate(&state, fee_rate).await?;
    let conn = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
    let profile = active_profile(&conn)?;
    let network = derivation::network_from_profile(&profile.network)?;
    let coins = send::load_spendable_coins(&conn, &profile.id, None, network)?;
    let selection = send::select_coins(&coins, value_doos as u64, rate).map_err(|e| {
        explain_shortfall(&conn, &profile.id, network, value_doos as u64, &coins, e)
    })?;
    Ok(serde_json::json!({
        "feeDoos": selection.fee,
        "changeDoos": selection.change,
        "inputTotalDoos": selection.input_total,
        "numInputs": selection.coins.len(),
    }))
}

// --- sign ------------------------------------------------------------------

/// Sign a draft using the unlocked signer session, materializing the signed tx.
#[tauri::command]
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn sign_tx_draft(
    state: State<'_, AppState>,
    app: AppHandle,
    draft_id: String,
) -> Result<TxDraftSummary, AppError> {
    sign_tx_draft_confirmed(&state, &app, &draft_id).await
}

/// Confirmation-gated signing, generic over the Tauri runtime so tests using
/// the mock runtime can drive it. Requires an explicit per-transaction
/// confirmation in the Rust-owned secure window BEFORE any signing. A
/// compromised/injected main webview can invoke this while the session is
/// unlocked, but it cannot forge the confirmation (a separate window it does
/// not control) and the window shows the real tx details so the user can
/// catch a swapped draft.
pub(crate) async fn sign_tx_draft_confirmed<R: Runtime>(
    state: &State<'_, AppState>,
    app: &AppHandle<R>,
    draft_id: &str,
) -> Result<TxDraftSummary, AppError> {
    let (details, bridge) = {
        let conn = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
        let draft = db::queries::get_tx_draft(&conn, draft_id)?
            .ok_or_else(|| AppError::NotFound(format!("draft {draft_id}")))?;
        refuse_unless_sendable(draft.status)?;
        // Refuse before asking: a draft that would no longer sign the
        // transaction it was built as is not shown for confirmation.
        let profile = db::queries::get_wallet_profile(&conn, &draft.wallet_profile_id)?
            .ok_or_else(|| {
                AppError::NotFound(format!("wallet profile {}", draft.wallet_profile_id))
            })?;
        let reserved = reserved_send_coins(&conn, &draft)?;
        ensure_reviewed(&draft, &profile, &reserved)?;
        let profile_id = draft.wallet_profile_id.clone();
        let mut details = confirm_details_with(
            &draft,
            &|blind| {
                db::queries::get_bid_by_blind(&conn, &profile_id, blind)
                    .ok()
                    .flatten()
            },
            &|id| db::queries::get_rosen_bridge(&conn, id).ok().flatten(),
        )?;
        warn_of_a_first_send(&conn, &draft, &mut details)?;
        let bridge = match bridge_record(&conn, &draft)? {
            Some(rec) => Some((
                rec,
                NodeRpcClient::for_profile(&conn, &draft.wallet_profile_id)?,
            )),
            None => None,
        };
        (details, bridge)
    };
    // Rosen's fee is read again before the window: the draft may be old.
    if let Some((rec, node)) = &bridge {
        crate::commands::rosen::recheck_bridge(node, rec).await?;
    }
    let confirm_text = typed_confirmation(&details).map(str::to_string);
    let confirm = prompt_secure(
        app,
        SecurePromptRequest {
            mode: "confirm".to_string(),
            title: "Confirm transaction".to_string(),
            message: "Review these details. This will sign and broadcast a transaction."
                .to_string(),
            details: Some(details),
            ..Default::default()
        },
    )
    .await?;
    if !confirm.confirmed {
        return Err(AppError::UserRejected);
    }
    // A REVOKE burns the name: it is signed only once the user has typed the
    // name in the secure window, and the backend checks what was typed, not
    // just the window's own check.
    if let Some(expected) = confirm_text {
        if confirm.value.as_ref().map(|v| v.trim()) != Some(expected.as_str()) {
            return Err(AppError::UserRejected);
        }
    }
    sign_tx_draft_inner(state, draft_id).await
}

/// The record of a Rosen bridge draft, `None` for any other draft.
fn bridge_record(
    conn: &rusqlite::Connection,
    draft: &db::queries::TxDraftRow,
) -> Result<Option<db::queries::RosenBridgeRow>, AppError> {
    if draft.action != ROSEN_BRIDGE_ACTION {
        return Ok(None);
    }
    db::queries::get_rosen_bridge(conn, &draft.id)?
        .map(Some)
        .ok_or_else(|| AppError::Other("corrupted draft: a bridge without its record".into()))
}

/// A send's coins: exactly those it reserved when it was built (I3). A send
/// is never re-selected over the wallet's other coins at sign time: a Max
/// send would then sweep coins that arrived after it was reviewed, and any
/// send could sign a transaction other than the one the user confirmed. A
/// send whose reservation is gone (released, or expired and taken by another
/// draft) is refused by [`ensure_reviewed`] and has to be built again.
/// Empty for every other action.
fn reserved_send_coins(
    conn: &rusqlite::Connection,
    draft: &db::queries::TxDraftRow,
) -> Result<Vec<send::SpendableCoin>, AppError> {
    if draft.action == "send_hns" {
        send::load_reserved_coins(conn, &draft.wallet_profile_id, &draft.id)
    } else {
        Ok(Vec::new())
    }
}

/// Said when a draft no longer builds the transaction it was reviewed as.
pub(crate) const NOT_THE_REVIEWED_TX: &str = "This draft no longer builds the transaction you \
     reviewed (its coins were released, spent or taken by another draft). Nothing was signed; \
     build it again.";

/// Refuse unless the transaction this draft would sign now is the one it was
/// built and reviewed as: rebuilt from what the draft holds (a send from the
/// coins it reserved, any other draft from its stored plan), it must have the
/// txid of the draft's summary, which is the txid the secure window shows,
/// and any change it returns must go to the account's own change address,
/// re-derived from the profile's xpub rather than read from the draft. Holds
/// for every signer; the Ledger path checks the txid again after the device
/// signs.
pub(crate) fn ensure_reviewed(
    draft: &db::queries::TxDraftRow,
    profile: &crate::noncustodial::types::WalletProfileSummary,
    reserved: &[send::SpendableCoin],
) -> Result<(), AppError> {
    let network = derivation::network_from_profile(&profile.network)?;
    let own_change = change_address(network, &profile.account_xpub)?;
    let account = u32::try_from(profile.account_index)
        .map_err(|_| AppError::Other("corrupted profile: account index".into()))?;
    let reviewed = local_txid_from_summary(&draft.summary_json)
        .ok_or_else(|| AppError::Other("corrupted draft: no txid to review".into()))?;
    let now = if draft.action == "send_hns" {
        let params: SendBuildParams = serde_json::from_str(&draft.signing_inputs_json)?;
        if Network::from_str_opt(&params.network) != Some(network) || params.account != account {
            return Err(AppError::Other(
                "corrupted draft: the send is not for this wallet's network and account".into(),
            ));
        }
        if params.change_address != own_change {
            return Err(AppError::Other(
                "refusing to sign: this send's change does not go to this wallet's own change \
                 address"
                    .into(),
            ));
        }
        if reserved.is_empty() {
            return Err(AppError::InvalidInput(NOT_THE_REVIEWED_TX.into()));
        }
        let plan = send::build_send_plan(
            network,
            params.account,
            reserved,
            &params.to_address,
            params.amount_doos,
            &params.change_address,
            params.rate_per_byte,
            params.max,
        )
        .map_err(|_| AppError::InvalidInput(NOT_THE_REVIEWED_TX.into()))?;
        crate::noncustodial::actions::rebuild_unsigned(&plan, network)?.txid()
    } else {
        let plan: crate::noncustodial::actions::DraftPlan =
            serde_json::from_str(&draft.signing_inputs_json)?;
        if Network::from_str_opt(&plan.network) != Some(network) || plan.account != account {
            return Err(AppError::Other(
                "corrupted draft: the plan is not for this wallet's network and account".into(),
            ));
        }
        if let Some(idx) = plan.change_output_index {
            let out = plan.outputs.get(idx).ok_or_else(|| {
                AppError::Other("corrupted draft: change output index out of bounds".into())
            })?;
            if out.address != own_change {
                return Err(AppError::Other(
                    "refusing to sign: the plan's change does not go to this wallet's own \
                     change address"
                        .into(),
                ));
            }
        }
        crate::noncustodial::actions::rebuild_unsigned(&plan, network)?.txid()
    };
    if now != reviewed {
        return Err(AppError::InvalidInput(NOT_THE_REVIEWED_TX.into()));
    }
    Ok(())
}

/// Refuse a signed transaction whose txid is not the one the draft was
/// reviewed as. Nothing is stored or sent when this fails.
fn ensure_signed_is_reviewed(signed_hex: &str, summary_json: &str) -> Result<(), AppError> {
    let reviewed = local_txid_from_summary(summary_json)
        .ok_or_else(|| AppError::Other("corrupted draft: no txid to review".into()))?;
    let raw = hex::decode(signed_hex)
        .map_err(|e| AppError::Other(format!("signed transaction is not hex: {e}")))?;
    let signed = crate::noncustodial::tx::Transaction::decode(&raw)?.txid();
    if signed != reviewed {
        return Err(AppError::Other(
            "the signed transaction is not the one you reviewed; nothing was saved or sent".into(),
        ));
    }
    Ok(())
}

/// The signing core, WITHOUT the secure-window confirmation. Not a Tauri
/// command — callers must have already obtained user confirmation (the
/// `sign_tx_draft` command does this). Kept separate so tests can drive signing
/// deterministically without opening a secure window.
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) async fn sign_tx_draft_inner(
    state: &State<'_, AppState>,
    draft_id: &str,
) -> Result<TxDraftSummary, AppError> {
    // 1. Load the draft + profile kind + session ttl. Also load spendable coins
    //    for the send path.
    let (draft, profile_kind, account_xpub, coins, ttl_ms, covenant_names) = {
        let conn = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
        let draft = db::queries::get_tx_draft(&conn, draft_id)?
            .ok_or_else(|| AppError::NotFound(format!("draft {draft_id}")))?;
        // Signing flips a draft to `signed`, which `broadcast_tx_draft` sends:
        // the same draft statuses are refused here.
        refuse_unless_sendable(draft.status)?;
        let profile = db::queries::get_wallet_profile(&conn, &draft.wallet_profile_id)?
            .ok_or_else(|| {
                AppError::NotFound(format!("wallet profile {}", draft.wallet_profile_id))
            })?;
        let profile_kind = profile.kind.clone();
        // Guard against unsupported plans before anything reads the plan for
        // the Ledger (`resolve_covenant_names` below parses it too).
        refuse_unsupported_ledger_plan(&profile_kind, &draft.action, &draft.signing_inputs_json)?;
        let account_xpub = profile.account_xpub.clone();
        // Exactly the coins this draft reserved (a send) and the transaction
        // it was reviewed as, or nothing is signed.
        let coins = reserved_send_coins(&conn, &draft)?;
        ensure_reviewed(&draft, &profile, &coins)?;
        let settings = db::queries::get_settings(&conn)?;
        // For Ledger covenant actions, resolve names by hash from tracked_name_states.
        let covenant_names = if profile_kind == "ledger_hardware" && draft.action != "send_hns" {
            crate::providers::ledger::resolve_covenant_names(
                &conn,
                &draft.signing_inputs_json,
                &profile.id,
            )?
        } else {
            Vec::new()
        };
        (
            draft,
            profile_kind,
            account_xpub,
            coins,
            session_ttl_ms(&settings),
            covenant_names,
        )
    };

    // 2. Sign, dispatching by profile kind (ledger vs hot) and action.
    let (signed_hex, summary_json) = if profile_kind == "ledger_hardware" {
        sign_via_ledger(&draft, &account_xpub, &coins, &covenant_names).await?
    } else {
        sign_via_hot_session(state, &draft, &coins, ttl_ms)?
    };

    // A Speed up child is checked again as signed (spec 2026-10-21 R8, R10).
    // Its one output must pay the account's own change address (branch 1,
    // index 0), derived here from the profile's xpub, not read from the plan.
    if draft.action == SPEED_UP_ACTION {
        let plan: crate::noncustodial::actions::DraftPlan =
            serde_json::from_str(&draft.signing_inputs_json)?;
        let network = Network::from_str_opt(&plan.network)
            .ok_or_else(|| AppError::InvalidInput(format!("bad network '{}'", plan.network)))?;
        crate::noncustodial::speed_up::recheck_signed_child(
            &signed_hex,
            &read_summary(&draft.summary_json)?,
            network,
            &change_address(network, &account_xpub)?,
        )?;
    }

    // 3. The signed transaction must be the one reviewed: its txid is the
    //    one the secure window showed (every signer, every action).
    ensure_signed_is_reviewed(&signed_hex, &draft.summary_json)?;

    // 4. Persist the signed tx and status.
    persist_signed_draft(state, draft_id, &signed_hex, &summary_json)?;

    load_draft_summary(state, draft_id)
}

/// Only a draft never sent, or one whose send is not settled
/// (`broadcast_pending`), is signed or sent. A sent one is the node's to
/// confirm; a `dropped` or `failed` one has had its coins released, which
/// another draft may hold by now.
fn refuse_unless_sendable(status: DraftStatus) -> Result<(), AppError> {
    match status {
        DraftStatus::Draft | DraftStatus::Signed | DraftStatus::BroadcastPending => Ok(()),
        DraftStatus::Broadcasted | DraftStatus::Confirmed => Err(AppError::InvalidInput(
            "this transaction was already sent".to_string(),
        )),
        DraftStatus::Failed | DraftStatus::Dropped => Err(AppError::InvalidInput(format!(
            "this transaction is {status} and its coins were released; build it again to send it"
        ))),
    }
}

/// Persist the signed hex + summary and flip the draft's status to `signed`.
fn persist_signed_draft(
    state: &State<'_, AppState>,
    draft_id: &str,
    signed_hex: &str,
    summary_json: &str,
) -> Result<(), AppError> {
    let conn = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
    db::queries::update_tx_draft_signed(&conn, draft_id, signed_hex, summary_json)?;
    Ok(())
}

/// The hot-wallet signing path — unchanged behaviour from before the Ledger
/// integration. Locks the in-memory signer session and dispatches by action.
#[cfg_attr(coverage_nightly, coverage(off))]
fn sign_via_hot_session(
    state: &State<'_, AppState>,
    draft: &db::queries::TxDraftRow,
    coins: &[send::SpendableCoin],
    ttl_ms: u128,
) -> Result<(String, String), AppError> {
    {
        let mut slot = state
            .signer
            .lock()
            .map_err(|e| AppError::Lock(e.to_string()))?;
        let session = slot.as_mut().ok_or(AppError::WalletLocked)?;
        session.authorize(&draft.wallet_profile_id, ttl_ms)?;

        if draft.action == "send_hns" {
            let params: SendBuildParams = serde_json::from_str(&draft.signing_inputs_json)?;
            let network = Network::from_str_opt(&params.network).ok_or_else(|| {
                AppError::InvalidInput(format!("bad network '{}'", params.network))
            })?;
            let built = send::build_send(
                session,
                network,
                params.account,
                coins,
                &params.to_address,
                params.amount_doos,
                &params.change_address,
                params.rate_per_byte,
                params.max,
            )?;
            let summary = TxSummary {
                action: "send_hns".to_string(),
                send_total_doos: (built.output_total - built.change) as i64,
                fee_doos: built.fee as i64,
                change_doos: built.change as i64,
                input_total_doos: built.input_total as i64,
                num_inputs: built.num_inputs as i64,
                recipient_address: Some(params.to_address.clone()),
                txid: Some(built.txid.clone()),
                warnings: Vec::new(),
            };
            Ok((built.tx_hex, serde_json::to_string(&summary)?))
        } else {
            // Covenant action: sign the persisted plan; keep its build-time summary.
            let plan: crate::noncustodial::actions::DraftPlan =
                serde_json::from_str(&draft.signing_inputs_json)?;
            let (hex, txid) = crate::noncustodial::actions::sign_plan(session, &plan)?;
            // The build-time summary carries the txid (Handshake txids hash
            // only the non-witness serialization, so signing can't change
            // it); `ensure_signed_is_reviewed` refuses a signed tx whose txid
            // differs, in release builds too.
            let _ = txid;
            Ok((hex, draft.summary_json.clone()))
        }
    }
}

/// Build `ChangeInfo` for a plan's claimed change output, but only after
/// verifying it really is our own change: re-derive the change address
/// (branch 1, index 0) from the account xpub and require it to match
/// `plan.outputs[idx].address`. Never trust `change_output_index` in
/// isolation — a wrong index would tell the device to hide an external
/// payee from the user's on-screen review instead of the actual change.
fn verify_ledger_change_output(
    plan: &crate::noncustodial::actions::DraftPlan,
    network: Network,
    account_xpub: &crate::noncustodial::hd::ExtendedPubKey,
) -> Result<Option<crate::providers::ledger::parse_mode::ChangeInfo>, AppError> {
    use crate::noncustodial::hd::bip44_path;
    use crate::providers::ledger::parse_mode::ChangeInfo;

    match plan.change_output_index {
        Some(idx) => {
            let output = plan.outputs.get(idx).ok_or_else(|| {
                AppError::Other(format!(
                    "ledger plan: change_output_index {idx} is out of bounds ({} outputs)",
                    plan.outputs.len()
                ))
            })?;
            let derived =
                derivation::derive_one(network, account_xpub, derivation::BRANCH_CHANGE, 0)?;
            if derived.address != output.address {
                return Err(AppError::Other(
                    "ledger plan: claimed change output does not match the account's own change address — refusing to sign".to_string(),
                ));
            }
            Ok(Some(ChangeInfo {
                output_index: idx as u8,
                address_version: 0, // p2wpkh
                path: bip44_path(network, plan.account, 1, 0).to_vec(),
            }))
        }
        None => Ok(None),
    }
}

/// Verify the connected Ledger's account xpub matches the wallet profile's
/// stored one. Without this, a different Ledger plugged in would sign with
/// its own keys while witness pubkeys (derived from the stored account_xpub)
/// stay the profile's — the draft is marked signed, coins stay reserved, and
/// broadcast fails on a script mismatch.
fn verify_ledger_device_identity(
    device_pubkey: &[u8; 33],
    device_chain_code: &[u8; 32],
    account_xpub: &crate::noncustodial::hd::ExtendedPubKey,
) -> Result<(), AppError> {
    let device_xpub =
        crate::noncustodial::hd::ExtendedPubKey::from_parts(device_pubkey, device_chain_code)?;
    if device_xpub.public != account_xpub.public
        || device_xpub.chain_code != account_xpub.chain_code
    {
        return Err(AppError::Other(
            "connected Ledger does not match this wallet profile's account xpub — wrong device plugged in? refusing to sign".to_string(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod ledger_signing_guards_tests {
    use super::*;
    use crate::noncustodial::actions::{DraftPlan, PlanOutput};
    use crate::noncustodial::hd::ExtendedPubKey;

    // Deterministic test-only "account xpub": derivation semantics (branch/
    // index) are identical regardless of depth, so using the master node
    // directly is fine for these tests (mirrors derivation.rs's test_xpub()).
    fn test_xpub() -> ExtendedPubKey {
        let seed = crate::noncustodial::hd::seed_from_mnemonic(
            "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about",
            "",
        )
        .unwrap();
        let master = crate::noncustodial::hd::ExtendedPrivKey::from_seed(&seed).unwrap();
        ExtendedPubKey::from_priv(&master)
    }

    fn plan_with_outputs(
        outputs: Vec<PlanOutput>,
        change_output_index: Option<usize>,
    ) -> DraftPlan {
        DraftPlan {
            version: 0,
            locktime: 0,
            account: 0,
            network: "mainnet".to_string(),
            inputs: Vec::new(),
            outputs,
            change_output_index,
        }
    }

    fn plain_output(value: u64, address: &str) -> PlanOutput {
        PlanOutput {
            value,
            address: address.to_string(),
            covenant_type: 0,
            covenant_items_hex: Vec::new(),
        }
    }

    #[test]
    fn change_output_none_when_plan_has_no_change() {
        let xpub = test_xpub();
        let plan = plan_with_outputs(vec![plain_output(1000, "hs1qrecipient")], None);
        let info = verify_ledger_change_output(&plan, Network::Main, &xpub).unwrap();
        assert!(info.is_none());
    }

    #[test]
    fn change_output_accepted_when_address_matches_derived_change() {
        let xpub = test_xpub();
        let change_addr =
            derivation::derive_one(Network::Main, &xpub, derivation::BRANCH_CHANGE, 0)
                .unwrap()
                .address;
        // Regression for the finalize-with-payment bug: change is NOT always
        // at index 1. Put it at index 2, behind a covenant output and a
        // third-party payment output, and confirm the guard follows the
        // index rather than assuming a fixed position.
        let plan = plan_with_outputs(
            vec![
                plain_output(500, "hs1qcovenant"),
                plain_output(2000, "hs1qthird-party-payment"),
                plain_output(1000, &change_addr),
            ],
            Some(2),
        );
        let info = verify_ledger_change_output(&plan, Network::Main, &xpub)
            .unwrap()
            .expect("change output should be recognized");
        assert_eq!(info.output_index, 2);
    }

    #[test]
    fn change_output_rejected_when_index_points_at_a_third_party_output() {
        // This is exactly the CRITICAL bug: change_output_index hardcoded to
        // 1 while the real change sits at index 2 (finalize-with-payment).
        // outputs[1] is a payment to a third party, not our own change — the
        // guard must refuse to treat it as change.
        let xpub = test_xpub();
        let change_addr =
            derivation::derive_one(Network::Main, &xpub, derivation::BRANCH_CHANGE, 0)
                .unwrap()
                .address;
        let plan = plan_with_outputs(
            vec![
                plain_output(500, "hs1qcovenant"),
                plain_output(2000, "hs1qthird-party-payment"),
                plain_output(1000, &change_addr),
            ],
            Some(1), // wrong: this is the third-party payment, not change
        );
        let err = verify_ledger_change_output(&plan, Network::Main, &xpub).unwrap_err();
        assert!(
            matches!(err, AppError::Other(ref msg) if msg.contains("does not match")),
            "expected a 'does not match' refusal, got {err:?}"
        );
    }

    #[test]
    fn change_output_rejected_when_index_out_of_bounds() {
        let xpub = test_xpub();
        let plan = plan_with_outputs(vec![plain_output(1000, "hs1qrecipient")], Some(5));
        let err = verify_ledger_change_output(&plan, Network::Main, &xpub).unwrap_err();
        assert!(
            matches!(err, AppError::Other(ref msg) if msg.contains("out of bounds")),
            "expected an 'out of bounds' refusal, got {err:?}"
        );
    }

    #[test]
    fn device_identity_accepted_when_pubkey_and_chain_code_match() {
        let xpub = test_xpub();
        let pubkey = xpub.public.serialize();
        let chain_code = xpub.chain_code;
        verify_ledger_device_identity(&pubkey, &chain_code, &xpub)
            .expect("matching device identity should be accepted");
    }

    #[test]
    fn device_identity_rejected_when_a_different_device_is_connected() {
        let profile_xpub = test_xpub();
        // A different device: same derivation machinery, different seed —
        // produces a different pubkey/chain code entirely.
        let other_seed = crate::noncustodial::hd::seed_from_mnemonic(
            "legal winner thank year wave sausage worth useful legal winner thank yellow",
            "",
        )
        .unwrap();
        let other_master =
            crate::noncustodial::hd::ExtendedPrivKey::from_seed(&other_seed).unwrap();
        let other_xpub = ExtendedPubKey::from_priv(&other_master);
        let pubkey = other_xpub.public.serialize();
        let chain_code = other_xpub.chain_code;

        let err = verify_ledger_device_identity(&pubkey, &chain_code, &profile_xpub).unwrap_err();
        assert!(
            matches!(err, AppError::Other(ref msg) if msg.contains("does not match this wallet profile")),
            "expected a device-mismatch refusal, got {err:?}"
        );
    }

    #[test]
    fn compute_send_summary_with_change_at_index_1() {
        // Standard send: recipient at [0], change at [1].
        let plan = DraftPlan {
            version: 0,
            locktime: 0,
            account: 0,
            network: "mainnet".to_string(),
            inputs: vec![crate::noncustodial::actions::PlanInput {
                txid: "aa".repeat(32),
                vout: 0,
                value: 100_000_000,
                branch: 0,
                child_index: 0,
                sighash_type: 1,
                sequence: crate::noncustodial::actions::FINAL_SEQUENCE,
                foreign_witness_hex: None,
                lock_key_name: None,
            }],
            outputs: vec![
                crate::noncustodial::actions::PlanOutput {
                    value: 90_000_000,
                    address: "hs1qrecipient".to_string(),
                    covenant_type: 0,
                    covenant_items_hex: Vec::new(),
                },
                crate::noncustodial::actions::PlanOutput {
                    value: 9_500_000,
                    address: "hs1qchange".to_string(),
                    covenant_type: 0,
                    covenant_items_hex: Vec::new(),
                },
            ],
            change_output_index: Some(1),
        };
        let summary =
            compute_send_summary(&plan, "abc123".to_string(), "hs1qrecipient".to_string()).unwrap();
        assert_eq!(summary.send_total_doos, 90_000_000);
        assert_eq!(summary.change_doos, 9_500_000);
        assert_eq!(summary.fee_doos, 500_000);
        assert_eq!(summary.input_total_doos, 100_000_000);
    }

    #[test]
    fn compute_send_summary_with_change_at_index_2_finalize_with_payment() {
        // Regression for M1: finalize-with-payment has covenant at [0],
        // payment at [1], change at [2]. The old hardcoded [1] would
        // misreport the payment as change.
        let plan = DraftPlan {
            version: 0,
            locktime: 0,
            account: 0,
            network: "mainnet".to_string(),
            inputs: vec![crate::noncustodial::actions::PlanInput {
                txid: "aa".repeat(32),
                vout: 0,
                value: 100_000_000,
                branch: 0,
                child_index: 0,
                sighash_type: 1,
                sequence: crate::noncustodial::actions::FINAL_SEQUENCE,
                foreign_witness_hex: None,
                lock_key_name: None,
            }],
            outputs: vec![
                crate::noncustodial::actions::PlanOutput {
                    value: 1_000_000,
                    address: "hs1qcovenant".to_string(),
                    covenant_type: 2, // REVEAL
                    covenant_items_hex: vec!["deadbeef".to_string()],
                },
                crate::noncustodial::actions::PlanOutput {
                    value: 50_000_000,
                    address: "hs1qpayment".to_string(),
                    covenant_type: 0,
                    covenant_items_hex: Vec::new(),
                },
                crate::noncustodial::actions::PlanOutput {
                    value: 48_500_000,
                    address: "hs1qchange".to_string(),
                    covenant_type: 0,
                    covenant_items_hex: Vec::new(),
                },
            ],
            change_output_index: Some(2),
        };
        let summary =
            compute_send_summary(&plan, "def456".to_string(), "hs1qpayment".to_string()).unwrap();
        // send_total = everything leaving the wallet that is NOT change
        // = covenant(1M) + payment(50M) = 51M. The key regression assertion
        // is that change is correctly read from index 2 (48.5M), NOT the
        // index-1 payment (50M) the old hardcoded code would have used.
        assert_eq!(summary.send_total_doos, 51_000_000);
        assert_eq!(summary.change_doos, 48_500_000);
        assert_eq!(summary.fee_doos, 500_000);
    }

    #[test]
    fn compute_send_summary_no_change() {
        // Sweep: all inputs go to recipient, no change.
        let plan = DraftPlan {
            version: 0,
            locktime: 0,
            account: 0,
            network: "mainnet".to_string(),
            inputs: vec![crate::noncustodial::actions::PlanInput {
                txid: "aa".repeat(32),
                vout: 0,
                value: 100_000_000,
                branch: 0,
                child_index: 0,
                sighash_type: 1,
                sequence: crate::noncustodial::actions::FINAL_SEQUENCE,
                foreign_witness_hex: None,
                lock_key_name: None,
            }],
            outputs: vec![crate::noncustodial::actions::PlanOutput {
                value: 99_500_000,
                address: "hs1qrecipient".to_string(),
                covenant_type: 0,
                covenant_items_hex: Vec::new(),
            }],
            change_output_index: None,
        };
        let summary =
            compute_send_summary(&plan, "xyz789".to_string(), "hs1qrecipient".to_string()).unwrap();
        assert_eq!(summary.send_total_doos, 99_500_000);
        assert_eq!(summary.change_doos, 0);
        assert_eq!(summary.fee_doos, 500_000);
    }

    #[test]
    fn compute_send_summary_rejects_corrupted_inverted_amounts() {
        // Regression for M2: output_total > input_total (corrupted draft).
        let plan = DraftPlan {
            version: 0,
            locktime: 0,
            account: 0,
            network: "mainnet".to_string(),
            inputs: vec![crate::noncustodial::actions::PlanInput {
                txid: "aa".repeat(32),
                vout: 0,
                value: 50_000_000, // small input
                branch: 0,
                child_index: 0,
                sighash_type: 1,
                sequence: crate::noncustodial::actions::FINAL_SEQUENCE,
                foreign_witness_hex: None,
                lock_key_name: None,
            }],
            outputs: vec![crate::noncustodial::actions::PlanOutput {
                value: 100_000_000, // output > input (impossible)
                address: "hs1qrecipient".to_string(),
                covenant_type: 0,
                covenant_items_hex: Vec::new(),
            }],
            change_output_index: None,
        };
        let err = compute_send_summary(&plan, "bad".to_string(), "hs1q".to_string()).unwrap_err();
        assert!(
            matches!(err, AppError::Other(ref msg) if msg.contains("corrupted draft")),
            "expected a 'corrupted draft' error, got {err:?}"
        );
    }
}

/// The Ledger signer streams every input as the wallet's own P2WPKH with a
/// final sequence (`providers/ledger/signing.rs`). A plan with a foreign
/// input, a lock coin of ours signed by its lock key, a custom sequence or a
/// lock time would be signed wrongly, so it is refused before the device is
/// touched, and so is every Shakedex draft and a plan that cannot be read. A
/// `send_hns` draft stores build parameters, not a plan: the signer builds
/// that plan from the wallet's own coins, so it has nothing to refuse.
pub(crate) fn refuse_unsupported_ledger_plan(
    profile_kind: &str,
    action: &str,
    plan_json: &str,
) -> Result<(), AppError> {
    if profile_kind != "ledger_hardware" || action == "send_hns" {
        return Ok(());
    }
    // Shakedex is for recovery-phrase wallets only (R16, R29), refused as a
    // class: the FINALIZE into a lock is an ordinary plan the device could
    // sign, and a class keeps a new Shakedex action from slipping past a
    // list of known ones.
    if crate::noncustodial::shakedex::is_shakedex_action(action) {
        return Err(AppError::InvalidInput(
            crate::noncustodial::shakedex::RECOVERY_PHRASE_ONLY.into(),
        ));
    }
    let plan = serde_json::from_str::<crate::noncustodial::actions::DraftPlan>(plan_json)
        .map_err(|e| AppError::Other(format!("corrupted draft: unreadable signing plan: {e}")))?;
    if plan.has_foreign_or_custom_inputs() {
        return Err(AppError::InvalidInput(
            crate::noncustodial::shakedex::RECOVERY_PHRASE_ONLY.into(),
        ));
    }
    Ok(())
}

/// The Ledger-hardware signing path. No in-memory signer session; instead
/// connects to the physical device and drives the parse+sign APDU dance.
/// Blocking HID I/O runs on a `spawn_blocking` task.
#[cfg_attr(coverage_nightly, coverage(off))]
async fn sign_via_ledger(
    draft: &db::queries::TxDraftRow,
    account_xpub_str: &str,
    coins: &[send::SpendableCoin],
    covenant_names: &[(usize, String)],
) -> Result<(String, String), AppError> {
    use crate::noncustodial::hd::ExtendedPubKey;
    use crate::providers::ledger::{signing::sign_transaction, LedgerSigner};

    // For send_hns, build a plan from the coin selection so both paths share
    // the same signing entry point.
    let (plan, summary_json, txid_expected) = if draft.action == "send_hns" {
        let params: SendBuildParams = serde_json::from_str(&draft.signing_inputs_json)?;
        let network = Network::from_str_opt(&params.network)
            .ok_or_else(|| AppError::InvalidInput(format!("bad network '{}'", params.network)))?;
        let plan = send::build_send_plan(
            network,
            params.account,
            coins,
            &params.to_address,
            params.amount_doos,
            &params.change_address,
            params.rate_per_byte,
            params.max,
        )?;
        // Compute the expected summary + txid from the unsigned tx so the
        // frontend sees the same fee/change it did at build time.
        let unsigned = crate::noncustodial::actions::rebuild_unsigned(&plan, network)?;
        let summary = compute_send_summary(&plan, unsigned.txid(), params.to_address.clone())?;
        // The expected txid must come from build_send_hns_draft's persisted
        // summary, not from this freshly-rebuilt plan: comparing the plan's
        // own txid against itself can never disagree, so it wouldn't catch a
        // rebuild that silently diverges from what the user previewed at
        // build time (different coins, different fee/change, a bug in
        // build_send_plan between build and sign). See local_txid_from_summary.
        let expected = local_txid_from_summary(&draft.summary_json).ok_or_else(|| {
            AppError::Other(
                "send_hns draft summary is missing a txid — refusing to sign".to_string(),
            )
        })?;
        (plan, serde_json::to_string(&summary)?, Some(expected))
    } else {
        // Covenant action: plan is already persisted. The build-time summary
        // carries the txid (Handshake txids hash the non-witness serialization
        // only, so signatures can't change it). Extract it as the expected
        // txid — we compare it against the device-returned txid below to catch
        // any parse-mode blob corruption or divergence between the plan we
        // sent and what the device actually signed.
        let plan: crate::noncustodial::actions::DraftPlan =
            serde_json::from_str(&draft.signing_inputs_json)?;
        let expected = local_txid_from_summary(&draft.summary_json).ok_or_else(|| {
            AppError::Other(
                "covenant draft summary is missing a txid — refusing to sign".to_string(),
            )
        })?;
        (plan, draft.summary_json.clone(), Some(expected))
    };

    let network = Network::from_str_opt(&plan.network)
        .ok_or_else(|| AppError::InvalidInput(format!("bad network '{}'", plan.network)))?;

    // Parse the stored xpub for local pubkey derivation.
    let account_xpub = ExtendedPubKey::from_xpub(network, account_xpub_str)?;

    // Build OutputName entries from the pre-resolved covenant names.
    let names = output_names_from_pairs(covenant_names);

    let change_info = verify_ledger_change_output(&plan, network, &account_xpub)?;

    // Blocking HID I/O runs on the blocking thread pool.
    let (hex, txid) = tokio::task::spawn_blocking(move || {
        let mut signer = LedgerSigner::connect()?;
        // Verify the app is present and reachable.
        let _version = signer.get_app_version()?;
        // No on-device confirmation needed; the xpub disclosure was already
        // approved at import time.
        let (device_pubkey, device_chain_code) =
            signer.get_account_pubkey(network, plan.account, false)?;
        verify_ledger_device_identity(&device_pubkey, &device_chain_code, &account_xpub)?;
        sign_transaction(
            &mut signer,
            &plan,
            &account_xpub,
            network,
            change_info.as_ref(),
            &names,
        )
    })
    .await
    .map_err(|e| AppError::Other(format!("ledger signing task failed: {e}")))??;

    // Verify the device signed the transaction the user previewed.
    // Handshake txids hash the non-witness serialization only, so a mismatch
    // means the device parsed a different tx than we sent — never broadcast it.
    // This check is mandatory for both send_hns and every covenant action.
    let expected = txid_expected.ok_or_else(|| {
        AppError::Other("internal: expected txid was not computed before signing".to_string())
    })?;
    if expected != txid {
        return Err(AppError::Other(format!(
            "ledger signed txid {txid} != expected {expected} — refusing to broadcast"
        )));
    }

    Ok((hex, summary_json))
}

/// Convert pre-resolved `(output_index, name)` pairs into the
/// [`OutputName`](crate::providers::ledger::parse_mode::OutputName) entries
/// that the parse-mode builder expects.
fn output_names_from_pairs(
    pairs: &[(usize, String)],
) -> Vec<crate::providers::ledger::parse_mode::OutputName> {
    pairs
        .iter()
        .map(
            |(idx, name)| crate::providers::ledger::parse_mode::OutputName {
                output_index: *idx,
                name: name.clone(),
            },
        )
        .collect()
}

/// Load the summary of the just-signed draft for the return value.
fn load_draft_summary(
    state: &State<'_, AppState>,
    draft_id: &str,
) -> Result<TxDraftSummary, AppError> {
    let conn = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
    let draft = db::queries::get_tx_draft(&conn, draft_id)?
        .ok_or_else(|| AppError::NotFound(format!("draft {draft_id}")))?;
    Ok(draft.to_summary())
}

/// Sign an arbitrary message with the wallet key that owns `name`, reproducing
/// hsd's `signmessagewithname` byte-for-byte (see `noncustodial::message`).
/// Used to satisfy third-party domain-claim verification (e.g. Namebase),
/// which asks the user to sign an exact message with the owning key and paste
/// the resulting signature back.
///
/// Not a spend: builds and broadcasts nothing. Requires the signer to be
/// unlocked for the SAME wallet profile that owns `name` — the private key
/// never leaves this function — and the user's confirmation in the secure
/// window, which shows the message in full: the renderer picks the text, and
/// the signature is a claim made in the name's owner's name. A message the
/// window could not show faithfully is refused before anyone is asked
/// (`check_message_can_be_shown`). Declined: `UserRejected`, nothing signed.
#[tauri::command]
pub async fn sign_name_message<R: Runtime>(
    app: AppHandle<R>,
    name: String,
    message: String,
    wallet_profile_id: Option<String>,
) -> Result<serde_json::Value, AppError> {
    crate::noncustodial::message::check_message_can_be_shown(&message)?;
    let state = app.state::<AppState>();
    let id = crate::commands::read::resolve_profile(&state, wallet_profile_id)?
        .ok_or_else(|| AppError::InvalidInput("no wallet profile selected".to_string()))?;

    // 1. DB: resolve the account index + the name's owner coin (branch/index),
    // and the signer-session ttl. `get_name_coin` only returns a hit when this
    // profile currently holds the name's owner UTXO (mirrors hsd `isClosed` —
    // no coin, no proof of ownership to sign for).
    let (account, coin, ttl_ms) = {
        let conn = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
        let profile = db::queries::get_wallet_profile(&conn, &id)?
            .ok_or_else(|| AppError::NotFound(format!("wallet profile {id}")))?;
        let coin = db::queries::get_name_coin(&conn, &id, &name)?.ok_or_else(|| {
            AppError::InvalidInput(format!("wallet does not own '{name}' (sync/own it first)"))
        })?;
        // Holding the owner coin is not owning the name. `get_name_coin`
        // resolves whatever `tracked_name_states.owner_txid` points at, and
        // during REVEAL that is our own REVEAL coin — hsd reports the highest
        // revealer as the owner long before anyone has won. Signing it would
        // produce a well-formed claim of ownership that every verifier
        // resolves as false.
        if !crate::noncustodial::covenants::is_registered_owner_covenant(Some(coin.covenant_type)) {
            return Err(AppError::InvalidInput(format!(
                "the name '{name}' is not registered yet — there is no ownership to prove"
            )));
        }
        let settings = db::queries::get_settings(&conn)?;
        (
            profile.account_index as u32,
            coin,
            session_ttl_ms(&settings),
        )
    };

    // 2. A signer that could not sign is refused before the user is asked
    // anything (a locked wallet unlocks first, then this runs again).
    {
        let mut slot = state
            .signer
            .lock()
            .map_err(|e| AppError::Lock(e.to_string()))?;
        slot.as_mut()
            .ok_or(AppError::WalletLocked)?
            .ensure_for(&id)?;
    }
    crate::commands::secure_confirm::confirm_rows(
        &app,
        "Sign message",
        "Check the message. Whoever receives the signature can show that the owner of this name \
         said this.",
        serde_json::json!({ "rows": [
            { "label": "Action", "value": "Sign a message with a name you own" },
            { "label": "Name", "value": name },
            { "label": "Signing address", "value": coin.address },
            { "label": "Message", "value": message },
        ]}),
    )
    .await?;

    // 3. Signer: mirror `sign_tx_draft`'s unlock + per-profile gate — the
    // unlocked session must belong to the SAME profile the coin was resolved
    // under, so one wallet's unlocked signer can never sign on another's
    // behalf. Checked again: the window may have stayed open past the expiry.
    let (signature, pubkey) = {
        let mut slot = state
            .signer
            .lock()
            .map_err(|e| AppError::Lock(e.to_string()))?;
        let session = slot.as_mut().ok_or(AppError::WalletLocked)?;
        session.authorize(&id, ttl_ms)?;

        let network = session.network();
        let path =
            crate::noncustodial::hd::bip44_path(network, account, coin.branch, coin.child_index);
        let child = session.master()?.derive_path(&path)?;
        let signature =
            crate::noncustodial::message::sign_handshake_message(&child.secret, &message);
        let pubkey = child.compressed_pubkey();
        (signature, pubkey)
    };

    Ok(serde_json::json!({
        "signature": signature,
        "publicKey": hex::encode(pubkey),
        "address": coin.address,
    }))
}

// --- broadcast -------------------------------------------------------------

/// Outcome of a broadcast attempt, as classified by
/// [`classify_broadcast_outcome_with_client`].
#[derive(Debug)]
pub(crate) enum BroadcastOutcome {
    /// Node accepted the tx and returned a txid.
    Success(String),
    /// Node returned a txid and the chain already shows the tx mined at this
    /// height (found by its outputs on a node without a transaction index).
    Mined(String, i64),
    /// Node returned a txid but did not take the tx ([`Taken::No`]).
    NotTaken(String),
    /// hsd refused the tx with its own JSON-RPC error (for
    /// `sendrawtransaction`, only a body it cannot decode) — the tx was
    /// definitively rejected and coins are unspent. The wrapped
    /// `AppError` is always the original `AppError::NodeRefused` from the client.
    RpcError(AppError),
    /// HTTP/transport failure (timeout, connection dropped, DNS, etc.) —
    /// the outcome is ambiguous; the tx may be in the node's mempool. The
    /// wrapped `AppError` preserves the original variant (e.g. `Http`,
    /// `InvalidInput` for read-only sources) so the caller can propagate the
    /// exact error type to the frontend.
    TransportError(AppError),
}

/// Client-injected broadcast outcome classification for [`broadcast_tx_draft`].
/// Calls `send_raw_transaction`, then [`taken_by_node_with_client`], and
/// classifies the result: success (txid, the node has it), mined, not taken,
/// RPC error (hsd's own refusal, see
/// [`crate::noncustodial::rpc::is_node_rejection`]), or transport error
/// (ambiguous: no reply, or a reply that is not hsd's). Testable against a
/// mock.
pub(crate) async fn classify_broadcast_outcome_with_client(
    client: &dyn crate::noncustodial::node_rpc::NodeRpc,
    signed_hex: &str,
) -> BroadcastOutcome {
    match client.send_raw_transaction(signed_hex).await {
        // hsd answers with the txid whatever its mempool does with the
        // transaction: only a look-up says whether the node has it.
        Ok(txid) => match taken_by_node_with_client(client, signed_hex, &txid).await {
            Taken::Yes | Taken::Unknown => BroadcastOutcome::Success(txid),
            Taken::Mined(height) => BroadcastOutcome::Mined(txid, height),
            Taken::No => BroadcastOutcome::NotTaken(txid),
        },
        // Only hsd's own refusal proves the transaction will not be accepted;
        // a reply that is not hsd's (a proxy's error page) is as ambiguous
        // as a dropped connection.
        Err(e) if crate::noncustodial::rpc::is_node_rejection(&e) => BroadcastOutcome::RpcError(e),
        Err(e) => BroadcastOutcome::TransportError(e),
    }
}

/// Client-injected RPC-fetch phase of [`sync_wallet_state`]. Given the wallet's
/// watch addresses, fetches every coin via `getcoinsbyaddress` per address, then
/// fetches the raw body of each distinct funding tx via `getrawtransaction`.
/// Returns `(all_coins, txs)` where `txs` is `(txid, height, raw_json_string)`.
/// The caller persists both to the DB.
///
/// Errors classify like the original: `AppError::Http` (transport) is mapped to
/// a "start hsd" hint, all other `getcoinsbyaddress` errors carry an
/// "is --index-address enabled?" hint. Failed `getrawtransaction` calls are
/// silently skipped — the tx cache is best-effort, not authoritative.
///
/// Testable against a mock without an AppState.
pub(crate) async fn fetch_wallet_coins_and_txs_with_client(
    client: &dyn crate::noncustodial::node_rpc::NodeRpc,
    addresses: &[String],
    node_url: &str,
) -> Result<
    (
        Vec<crate::noncustodial::rpc::NodeCoin>,
        Vec<(String, Option<i64>, String)>,
    ),
    AppError,
> {
    let mut all_coins = Vec::new();
    for addr in addresses {
        match client.get_coins_by_address(addr).await {
            Ok(mut coins) => all_coins.append(&mut coins),
            Err(e) => {
                return Err(match e {
                    AppError::Http(_) => AppError::Rpc(format!(
                        "Can't reach your local node at {node_url}. Start hsd (with --index-address) \
                         to sync and send. Reads still work via the explorer."
                    )),
                    other => AppError::Rpc(format!(
                        "getcoinsbyaddress failed for {addr} (is the node's --index-address enabled?): {other}"
                    )),
                });
            }
        }
    }

    let mut txs: Vec<(String, Option<i64>, String)> = Vec::new();
    let mut seen_txids = std::collections::HashSet::new();
    for coin in &all_coins {
        if !seen_txids.insert(coin.txid.clone()) {
            continue;
        }
        if let Ok(raw) = client.get_raw_transaction(&coin.txid).await {
            txs.push((coin.txid.clone(), coin.height, raw.to_string()));
        }
    }

    Ok((all_coins, txs))
}

/// Turn a bare "insufficient funds" from coin selection into one that names
/// immature coinbase when that is the real reason. Coin selection only sees the
/// coins it was handed; the balance split lives in `compute_balances`, so the
/// explanation is assembled here where both are reachable. Any other error, and
/// any DB failure while looking up balances, passes straight through — this
/// only ever improves a message, never replaces a different failure.
fn explain_shortfall(
    conn: &rusqlite::Connection,
    profile_id: &str,
    network: crate::noncustodial::network::Network,
    needed: u64,
    coins: &[crate::noncustodial::send::SpendableCoin],
    err: AppError,
) -> AppError {
    let AppError::InvalidInput(ref msg) = err else {
        return err;
    };
    if !msg.starts_with("insufficient funds") {
        return err;
    }
    let Ok(balances) = sync::compute_balances(conn, profile_id, network) else {
        return err;
    };
    if balances.immature <= 0 {
        return crate::noncustodial::send::explain_waiting_coins(conn, profile_id, err);
    }
    let available: u64 = coins.iter().map(|c| c.value).sum();
    AppError::InvalidInput(crate::noncustodial::send::shortfall_message(
        needed,
        available,
        balances.immature,
        balances.immature_in_blocks,
    ))
}

/// Refuses a purchase whose record is gone, or whose paid step is no longer
/// its listing's current one since it was reviewed. Nothing is sent either way.
async fn recheck_purchase(
    client: &NodeRpcClient,
    network: Option<&str>,
    purchase: Option<&db::queries::ShakedexPurchase>,
    plan_json: &str,
) -> Result<(), AppError> {
    let p = purchase.ok_or_else(|| {
        AppError::InvalidInput(
            "this purchase is no longer recorded — review the purchase again".to_string(),
        )
    })?;
    let network = network.ok_or_else(|| {
        AppError::InvalidInput(
            "the purchase's wallet profile is gone; the purchase was not sent".into(),
        )
    })?;
    let network = crate::noncustodial::derivation::network_from_profile(network)?;
    let paid = p.paid_doos().map_err(|e| {
        AppError::InvalidInput(format!(
            "{e}, so it could not be re-checked; the purchase was not sent"
        ))
    })?;
    let paid_lock_time = crate::noncustodial::shakedex::purchase::plan_lock_time(plan_json)?;
    crate::noncustodial::shakedex::verify::recheck_price(
        client,
        network,
        &p.listing_json,
        paid,
        paid_lock_time,
    )
    .await
}

/// Broadcast a signed draft via node RPC.
#[tauri::command]
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn broadcast_tx_draft(
    state: State<'_, AppState>,
    draft_id: String,
) -> Result<BroadcastResult, AppError> {
    let (
        signed_hex,
        expected_network,
        settings,
        client,
        purchase,
        maybe_sent,
        lock_name,
        speed_up,
        bridge,
    ) = {
        let conn = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
        let draft = db::queries::get_tx_draft(&conn, &draft_id)?
            .ok_or_else(|| AppError::NotFound(format!("draft {draft_id}")))?;
        // `Some(None)`: a purchase draft whose record is gone.
        let purchase = if draft.action == PURCHASE_ACTION {
            Some((
                db::queries::get_shakedex_purchase_by_draft(&conn, &draft_id)?,
                draft.signing_inputs_json.clone(),
            ))
        } else {
            None
        };
        refuse_unless_sendable(draft.status)?;
        let maybe_sent = db::queries::may_have_reached_chain(draft.status);
        let bridge = bridge_record(&conn, &draft)?;
        // A lock TRANSFER, and the FINALIZE into the lock, are judged by R31
        // again before they are sent.
        let lock_send = match draft.action.as_str() {
            LOCK_ACTION => Some(LockSend::Transfer),
            LOCK_FINALIZE_ACTION => Some(LockSend::Finalize),
            _ => None,
        };
        let lock_name = match lock_send {
            Some(send) => {
                let summary: serde_json::Value = serde_json::from_str(&draft.summary_json)?;
                Some((
                    summary["name"]
                        .as_str()
                        .ok_or_else(|| AppError::Other("lock draft without its name".into()))?
                        .to_string(),
                    send,
                ))
            }
            None => None,
        };
        // An unsent purchase draft past its coin reservation is discarded
        // with its purchase, as the sync would: its coins may fund another
        // draft by now. Refused here, at the TTL, a send always starts well
        // before the sync's own deletion (`shakedex_jobs::SEND_GRACE_SECS`).
        if let Some((Some(p), _)) = &purchase {
            if db::queries::delete_abandoned_shakedex_purchase(
                &conn,
                &p.id,
                &draft_id,
                crate::noncustodial::send::RESERVATION_TTL_SECS,
            )? {
                return Err(AppError::InvalidInput(
                    "this purchase was prepared more than an hour ago — review the purchase again"
                        .to_string(),
                ));
            }
        }
        let network =
            db::queries::get_wallet_profile(&conn, &draft.wallet_profile_id)?.map(|p| p.network);
        let signed = draft
            .signed_tx_hex
            .ok_or_else(|| AppError::InvalidInput("draft is not signed yet".to_string()))?;
        let settings = db::queries::get_settings(&conn)?;
        // Per-profile node override routing (ADR-001): broadcast through the
        // draft's own profile's effective node config, not the raw global.
        // `remote_broadcast_allowed` is a user-wide opt-in — it stays on the
        // global settings map by design.
        let client = NodeRpcClient::for_profile(&conn, &draft.wallet_profile_id)?;
        let speed_up = draft.action == SPEED_UP_ACTION;
        (
            signed, network, settings, client, purchase, maybe_sent, lock_name, speed_up, bridge,
        )
    };

    // Refused up-front (read-only source, remote node without the opt-in,
    // node on another chain) so the draft is not left in an ambiguous
    // `broadcast_pending` state and the signed transaction never reaches a
    // node the user did not mean to send through.
    crate::noncustodial::rpc::broadcast_gates(&client, &settings, expected_network.as_deref())
        .await?;
    // A bridge's payload declares the fees read when it was built; it is
    // sent only while Rosen still declares them (it may have been signed
    // days ago, or be a retry of a dropped one).
    if let Some(rec) = &bridge {
        crate::commands::rosen::recheck_bridge(&client, rec).await?;
    }
    // A Shakedex purchase pays the step that was current when it was
    // reviewed. Refused before sending (the current step changed, or the
    // price could not be re-checked), the purchase must be reviewed again:
    // its draft and record are discarded here, so no screen has to tell the
    // refusal apart from a failed send. A retry of an attempt the node may
    // already hold (`broadcast_pending`) keeps its draft and record for the
    // sync to resolve, and still reports the re-check's reason.
    if let Some((p, plan_json)) = purchase {
        if let Err(e) =
            recheck_purchase(&client, expected_network.as_deref(), p.as_ref(), &plan_json).await
        {
            if !maybe_sent {
                let conn = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
                db::queries::delete_tx_draft(&conn, &draft_id)?;
            }
            return Err(e);
        }
    }

    // R31 at send time (the lock, or its FINALIZE, may be sent days after
    // it was built). A refused lock TRANSFER discards an unsent draft with
    // its Locking listing, so the name is free to renew; a refused FINALIZE
    // keeps its signed draft and its Finalizing listing (deleting it would
    // drop the signed steps). A node that cannot say leaves everything, and
    // nothing is sent.
    if let Some((name, send)) = lock_name {
        let network =
            derivation::network_from_profile(expected_network.as_deref().ok_or_else(|| {
                AppError::InvalidInput("the lock's wallet profile is gone; nothing was sent".into())
            })?)?;
        if let Some(refusal) =
            crate::commands::draft_ctx::recheck_lock_expiry(&client, network, &name, send).await?
        {
            if send == LockSend::Transfer && !maybe_sent {
                let conn = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
                db::queries::delete_tx_draft(&conn, &draft_id)?;
            }
            return Err(refusal);
        }
    }

    // A Speed up child is sent only while its parent waits in the node's
    // mempool (spec 2026-10-21 R14).
    if speed_up {
        crate::commands::speed_up::recheck_before_broadcast(&state.db, &client, &draft_id).await?;
    }

    let outcome = classify_broadcast_outcome_with_client(&client, &signed_hex).await;
    let conn = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
    match outcome {
        BroadcastOutcome::Success(txid) => {
            db::queries::update_tx_draft_status(
                &conn,
                &draft_id,
                DraftStatus::Broadcasted,
                None,
                Some(&txid),
            )?;
            Ok(BroadcastResult {
                draft_id,
                txid,
                status: DraftStatus::Broadcasted,
            })
        }
        BroadcastOutcome::Mined(txid, height) => {
            db::queries::update_tx_draft_status(
                &conn,
                &draft_id,
                DraftStatus::Broadcasted,
                None,
                Some(&txid),
            )?;
            db::queries::update_tx_draft_confirmation(&conn, &draft_id, height, None)?;
            Ok(BroadcastResult {
                draft_id,
                txid,
                status: DraftStatus::Confirmed,
            })
        }
        // Not sent: held as `broadcast_pending` (coins kept, retry allowed)
        // for the confirmation poll to resolve from the chain.
        BroadcastOutcome::NotTaken(_) => {
            db::queries::update_tx_draft_status(
                &conn,
                &draft_id,
                DraftStatus::BroadcastPending,
                Some(NOT_TAKEN),
                None,
            )?;
            Err(AppError::Rpc(NOT_TAKEN.to_string()))
        }
        BroadcastOutcome::RpcError(e) => {
            // hsd's refusal itself, so its words are said once.
            let msg = e.to_string();
            db::queries::update_tx_draft_status(
                &conn,
                &draft_id,
                DraftStatus::Failed,
                Some(&msg),
                None,
            )?;
            db::queries::release_reserved_utxos_for_draft(&conn, &draft_id)?;
            Err(e)
        }
        BroadcastOutcome::TransportError(e) => {
            let msg = e.to_string();
            db::queries::update_tx_draft_status(
                &conn,
                &draft_id,
                DraftStatus::BroadcastPending,
                Some(&msg),
                None,
            )?;
            Err(e)
        }
    }
}

/// The block a `getrawtransaction` reply puts the transaction in, `None` in
/// the mempool. hsd always sends `confirmations` and `blockhash` and no height
/// (hsd 8.0.0 `lib/node/rpc.js` `txToJSON`: 0 and `null` in the mempool, at
/// least 1 and the block's hash once mined), so the height is `tip -
/// confirmations + 1`. A reply without `confirmations`, or whose two fields
/// disagree on whether it is mined, is not hsd's answer and decides nothing.
fn raw_tx_mined_height(tx: &serde_json::Value, tip: i64) -> Result<Option<i64>, AppError> {
    let confs = tx.get("confirmations").and_then(|v| v.as_i64());
    let block = tx.get("blockhash");
    let mined = block
        .and_then(|b| b.as_str())
        .is_some_and(|h| !h.is_empty());
    let in_mempool = block.is_some_and(|b| b.is_null());
    match confs {
        Some(0) if in_mempool => Ok(None),
        Some(c) if c >= 1 && mined => Ok(Some((tip - c + 1).max(0))),
        _ => Err(AppError::Rpc(format!(
            "node's transaction reply is not hsd's (confirmations {confs:?}, blockhash {block:?})"
        ))),
    }
}

/// Grace window before a) a broadcast-but-unfound `broadcasted` tx is judged
/// `dropped`, and b) a `broadcast_pending` (transport-ambiguous) draft the
/// node still can't identify is judged `failed` (I5 broadcast_pending
/// auto-resolution). Originally 90s; widened to ~10 minutes because 90s is
/// tight enough for ordinary mempool-relay/node-lag jitter to false-positive
/// as "evicted", especially for the `broadcast_pending` case where the first
/// attempt may not even have reached the node yet. A settings-configurable
/// value was considered (per the task brief) and skipped for now — a single
/// well-named constant is enough, matching the pattern already used for
/// `EXPIRING_SOON_THRESHOLD_DAYS` elsewhere; revisit if node-lag reports come
/// in that need it tuned per-deployment.
const EVICTION_GRACE_SECS: i64 = 600;

/// Confirmation depth beyond which a `confirmed` draft is considered deeply
/// buried and stops being re-polled entirely (I5 core). Below this depth, a
/// reorg that un-mines the tx is still realistic, so the draft is re-verified
/// against the node on every refresh; a reorg past this many blocks is
/// treated as practically impossible, the same "safe" assumption commonly
/// used for finality on Bitcoin-family chains.
const CONFIRMATION_FINALITY_DEPTH: i64 = 12;

/// How long a `dropped` or `failed` draft is still looked for on chain: hsd
/// keeps a transaction in its mempool for 72 hours
/// (`policy.MEMPOOL_EXPIRY_TIME`), so a node that held it may still have it
/// mined that long after this wallet's verdict.
const RELEASED_WATCH_SECS: i64 = 72 * 60 * 60;

/// Extract the txid a draft's `summary_json` already carries. Both plain-send
/// [`crate::noncustodial::types::TxSummary`] and the covenant-action
/// `ActionSummary` (`commands::names`) serialize a `"txid"` field, computed
/// via [`crate::noncustodial::tx::Transaction::txid`] — covenant drafts
/// populate it at BUILD time (`persist_with_conn` stores the plan's txid),
/// plain sends at SIGN time (`build_send_hns_draft` writes `txid: None`; the
/// summary is rebuilt with the txid in `sign_tx_draft`). Either way it is
/// present by the time a draft can be `broadcast_pending` (only signed drafts
/// broadcast), and the Handshake txid hashes only the NON-witness
/// serialization, so it is fixed before signing and identical after, meaning
/// this is exactly the txid a successful broadcast would report. Reading it back here (rather than
/// re-parsing `signed_tx_hex` into a `Transaction` and recomputing) reuses
/// the same computation without reimplementing any hashing/parsing, and
/// is the only way to identify a `broadcast_pending` draft on the node: its
/// DB `txid` column is NULL (the ambiguous `sendrawtransaction` call never
/// returned one — see `broadcast_tx_draft`).
fn local_txid_from_summary(summary_json: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(summary_json)
        .ok()
        .and_then(|v| {
            v.get("txid")
                .and_then(|t| t.as_str())
                .map(|s| s.to_string())
        })
}

/// A draft's transaction bytes: signed once it is, else unsigned (the same
/// inputs, outputs and txid).
fn draft_hex(d: &db::queries::TxDraftRow) -> &str {
    d.signed_tx_hex.as_deref().unwrap_or(&d.unsigned_tx_hex)
}

/// Why a draft whose coin another transaction spent was dropped.
pub(crate) const SPENT_ELSEWHERE: &str = "Another transaction spent this transaction's coins, so it can never confirm. Nothing was paid by this transaction.";

/// The note of a draft dropped because a coin it spends is gone: a Speed up
/// child's one coin is its parent's change, so it names the parent that did
/// not confirm instead (spec 2026-10-21 R15).
pub(crate) fn spent_elsewhere_note(d: &db::queries::TxDraftRow) -> String {
    if d.action == SPEED_UP_ACTION {
        if let Ok(s) = serde_json::from_str::<SpeedUpSummary>(&d.summary_json) {
            return crate::noncustodial::speed_up::parent_died_reason(&s.parent_txid);
        }
    }
    SPENT_ELSEWHERE.to_string()
}

/// Whether the node keeps a transaction index, asked at most once per
/// refresh: the coinbase of the tip block is mined, so hsd finds it with
/// `getrawtransaction` exactly when it has the index. `None` when the answer
/// is not hsd's or does not come.
#[derive(Default)]
struct TxIndexProbe(Option<Option<bool>>);

impl TxIndexProbe {
    async fn get(
        &mut self,
        client: &dyn crate::noncustodial::node_rpc::NodeRpc,
        tip: i64,
    ) -> Option<bool> {
        if self.0.is_none() {
            self.0 = Some(node_has_tx_index_with_client(client, tip).await);
        }
        self.0.flatten()
    }
}

/// Re-poll the node for the on-chain status of this profile's in-flight drafts.
///
/// Three states are tracked (I5):
///   - `broadcasted` → `confirmed` (mined, ≥1 confirmation, recording the
///     block height) or `dropped` (accepted then evicted, or never confirmed
///     past the grace window — e.g. an auction bid that missed its window).
///   - `confirmed` → re-verified against the node until it reaches
///     [`CONFIRMATION_FINALITY_DEPTH`] confirmations (a cheap SQL-side
///     exit stops polling it after that). If the node no longer knows the tx
///     at its recorded height, a reorg un-mined it: revert to `broadcasted`
///     (clearing the height) so it re-enters ordinary mempool tracking — the
///     eviction-grace logic above then decides if it lands again or is
///     eventually `dropped`.
///   - `broadcast_pending` (a transport-ambiguous broadcast whose outcome was
///     never confirmed — see `broadcast_tx_draft`) → the node is queried for
///     the LOCALLY-computed txid ([`local_txid_from_summary`]); known
///     (mempool or mined) promotes it to `broadcasted`/`confirmed` exactly
///     like a normal broadcast, closing the indefinite reservation hold and
///     the "mined-then-retried" mislabel; definitively unknown (hsd's own
///     "Transaction not found.", see
///     [`crate::noncustodial::rpc::is_tx_not_found`]) past the grace
///     window since the draft's last update is treated like a failed
///     broadcast: `failed`, reservation released.
///
/// Soft-fails to a no-op when the node is unreachable, so reads stay node-free
/// and no draft is ever touched on a transient blip.
#[tauri::command]
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn refresh_tx_confirmations(
    state: State<'_, AppState>,
    wallet_profile_id: Option<String>,
) -> Result<serde_json::Value, AppError> {
    fn empty_result(profile_id: Option<&str>, node_reachable: bool) -> serde_json::Value {
        serde_json::json!({
            "walletProfileId": profile_id,
            "nodeReachable": node_reachable,
            "checked": 0, "confirmed": 0, "dropped": 0,
            "reverted": 0, "promoted": 0, "failed": 0, "revived": 0,
        })
    }

    // 1. Resolve the profile + node client. Drafts are NOT fetched yet — the
    //    confirmed-draft depth filter needs the current chain tip, which is
    //    only known after probing the node in step 2.
    let (profile_id, client) = {
        let conn = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
        let id = match wallet_profile_id {
            Some(id) => id,
            None => db::queries::get_active_profile_id(&conn)?,
        };
        if id.is_empty() {
            return Ok(empty_result(None, false));
        }
        // Per-profile node override routing (ADR-001).
        let client = NodeRpcClient::for_profile(&conn, &id)?;
        (id, client)
    };

    // 2. Probe the node. Unreachable → soft no-op (never touch drafts on a blip).
    let tip = match client.get_blockchain_info().await {
        Ok(info) => info.blocks,
        Err(_) => return Ok(empty_result(Some(&profile_id), false)),
    };

    // 3. Snapshot the drafts to poll, now that the tip is known.
    let drafts = {
        let conn = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
        db::queries::list_drafts_awaiting_confirmation(
            &conn,
            &profile_id,
            tip,
            CONFIRMATION_FINALITY_DEPTH,
        )?
    };
    let released = {
        let conn = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
        db::queries::list_released_drafts_to_watch(&conn, &profile_id, RELEASED_WATCH_SECS)?
    };
    if drafts.is_empty() && released.is_empty() {
        return Ok(empty_result(Some(&profile_id), true));
    }

    // 4. Classify each draft from the node (network I/O, no lock held).
    //    `confirmed_updates` carries an optional txid to persist alongside the
    //    height — needed when a `broadcast_pending` draft (no DB txid yet) is
    //    promoted straight to `confirmed` in one step.
    let mut confirmed_updates: Vec<(String, i64, Option<String>)> = Vec::new();
    let mut maybe_dropped: Vec<String> = Vec::new();
    let mut reverted: Vec<String> = Vec::new();
    let mut promoted_broadcasted: Vec<(String, String)> = Vec::new();
    let mut maybe_failed_pending: Vec<String> = Vec::new();
    let mut maybe_spent_elsewhere: Vec<String> = Vec::new();
    let mut tx_index = TxIndexProbe::default();

    for d in &drafts {
        if d.status == DraftStatus::BroadcastPending {
            let txid = match local_txid_from_summary(&d.summary_json) {
                Some(t) => t,
                None => continue, // can't identify the tx; nothing to poll
            };
            match client.get_raw_transaction(&txid).await {
                Ok(tx) => match raw_tx_mined_height(&tx, tip) {
                    Ok(Some(height)) => confirmed_updates.push((d.id.clone(), height, Some(txid))),
                    // Known to the node (mempool), just not mined yet.
                    Ok(None) => promoted_broadcasted.push((d.id.clone(), txid)),
                    // Not hsd's answer: no verdict.
                    Err(_) => {}
                },
                // hsd's own "never seen this tx": on a node without a
                // transaction index also the answer for a MINED one, so the
                // chain decides (`chain_evidence_with_client`). A purchase is
                // given up only by the purchase job, after its one
                // rebroadcast (R13).
                Err(e) if crate::noncustodial::rpc::is_tx_not_found(&e) => {
                    if d.action == PURCHASE_ACTION {
                        continue;
                    }
                    match chain_evidence_with_client(&client, draft_hex(d), &txid).await {
                        ChainEvidence::Mined(height) => {
                            confirmed_updates.push((d.id.clone(), height, Some(txid)))
                        }
                        ChainEvidence::InputsUnspent => maybe_failed_pending.push(d.id.clone()),
                        ChainEvidence::InputsSpent
                            if tx_index.get(&client, tip).await == Some(true) =>
                        {
                            maybe_spent_elsewhere.push(d.id.clone())
                        }
                        ChainEvidence::InputsSpent | ChainEvidence::Unknown => {}
                    }
                }
                // Transport error or a reply that is not hsd's (a proxy's
                // page): no definitive answer, leave as-is.
                Err(_) => {}
            }
            continue;
        }

        // `confirmed` and `broadcasted` drafts both always carry a txid (set
        // at the point they first became `broadcasted`).
        let txid = match &d.txid {
            Some(t) => t,
            None => continue,
        };
        match client.get_raw_transaction(txid).await {
            Ok(tx) => match raw_tx_mined_height(&tx, tip) {
                Ok(Some(height)) => confirmed_updates.push((d.id.clone(), height, None)),
                // Was confirmed, now back in the mempool — no longer confirmed
                // at its recorded height (reorg).
                Ok(None) if d.status == DraftStatus::Confirmed => reverted.push(d.id.clone()),
                // Still in the mempool as expected; leave it `broadcasted`.
                Ok(None) => {}
                // Not hsd's answer: no verdict.
                Err(_) => {}
            },
            // Only hsd's own "not found" says the node does not know the tx,
            // and on a node without a transaction index it says so of every
            // mined tx too: the chain decides (`chain_evidence_with_client`).
            // A purchase is the purchase job's to give up (see above).
            Err(e) if crate::noncustodial::rpc::is_tx_not_found(&e) => {
                if d.action == PURCHASE_ACTION && d.status != DraftStatus::Confirmed {
                    continue;
                }
                match chain_evidence_with_client(&client, draft_hex(d), txid).await {
                    ChainEvidence::Mined(height) => {
                        confirmed_updates.push((d.id.clone(), height, None))
                    }
                    // Every coin it spends is unspent: a reorg un-mined a
                    // `confirmed` one; a `broadcasted` one is a candidate for
                    // `dropped` (grace window applied below).
                    ChainEvidence::InputsUnspent if d.status == DraftStatus::Confirmed => {
                        reverted.push(d.id.clone())
                    }
                    ChainEvidence::InputsUnspent => maybe_dropped.push(d.id.clone()),
                    // A coin it spends is spent and none of its outputs is a
                    // coin. With a transaction index, hsd's not-found means it
                    // is in no block: another transaction spent the coin.
                    // Without one, it may be mined with its outputs spent
                    // since: no verdict.
                    ChainEvidence::InputsSpent
                        if tx_index.get(&client, tip).await == Some(true) =>
                    {
                        if d.status == DraftStatus::Confirmed {
                            reverted.push(d.id.clone());
                        } else {
                            maybe_spent_elsewhere.push(d.id.clone());
                        }
                    }
                    ChainEvidence::InputsSpent | ChainEvidence::Unknown => {}
                }
            }
            // Transport error or a reply that is not hsd's: skip; the next
            // tick retries.
            Err(_) => {}
        }
    }

    // 4b. A `dropped` or `failed` draft mined after all (other nodes held it,
    //     or this node lost its mempool on a restart): confirmed, so it never
    //     reads "not sent" for a payment that went through. Only a mined
    //     transaction is a verdict here; a purchase is the purchase job's.
    let mut revived = 0;
    for d in released.iter().filter(|d| d.action != PURCHASE_ACTION) {
        let Some(txid) = d
            .txid
            .clone()
            .or_else(|| local_txid_from_summary(&d.summary_json))
        else {
            continue;
        };
        let height = match client.get_raw_transaction(&txid).await {
            Ok(tx) => raw_tx_mined_height(&tx, tip).ok().flatten(),
            Err(e) if crate::noncustodial::rpc::is_tx_not_found(&e) => {
                match chain_evidence_with_client(&client, draft_hex(d), &txid).await {
                    ChainEvidence::Mined(height) => Some(height),
                    _ => None,
                }
            }
            Err(_) => None,
        };
        if let Some(height) = height {
            confirmed_updates.push((d.id.clone(), height, Some(txid)));
            revived += 1;
        }
    }

    // 5. Persist under the lock.
    let (n_conf, n_drop, n_revert, n_promote, n_fail) = {
        let conn = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
        for (id, height, txid) in &confirmed_updates {
            db::queries::update_tx_draft_confirmation(&conn, id, *height, txid.as_deref())?;
        }
        let mut n_drop = 0;
        for id in &maybe_dropped {
            if db::queries::draft_updated_age_secs(&conn, id)? >= EVICTION_GRACE_SECS {
                db::queries::update_tx_draft_status(
                    &conn,
                    id,
                    DraftStatus::Dropped,
                    Some(
                        "Broadcast but never confirmed — likely evicted from the mempool \
                         (e.g. an auction bid that missed its window). The coins were not moved.",
                    ),
                    None,
                )?;
                // The broadcast never landed — the coins were never actually
                // spent, so free the reservation now instead of leaving it
                // locked for up to the full TTL.
                db::queries::release_reserved_utxos_for_draft(&conn, id)?;
                n_drop += 1;
            }
        }
        for id in &reverted {
            db::queries::revert_tx_draft_to_broadcasted(
                &conn,
                id,
                "No longer found at its recorded confirmation height — likely a chain \
                 reorg un-mined it. Re-tracking as broadcast; it may be re-mined or \
                 eventually judged dropped.",
            )?;
        }
        for (id, txid) in &promoted_broadcasted {
            // Deliberately do NOT touch the coin reservation here — same
            // reasoning as a fresh successful broadcast (see
            // `broadcast_tx_draft`): the node accepting/holding the tx
            // doesn't mean sync has marked the inputs spent yet, and the
            // reservation is what closes that window.
            db::queries::update_tx_draft_status(
                &conn,
                id,
                DraftStatus::Broadcasted,
                None,
                Some(txid),
            )?;
        }
        let mut n_fail = 0;
        for id in &maybe_failed_pending {
            if db::queries::draft_updated_age_secs(&conn, id)? >= EVICTION_GRACE_SECS {
                db::queries::update_tx_draft_status(
                    &conn,
                    id,
                    DraftStatus::Failed,
                    Some(
                        "Broadcast outcome could not be confirmed by the node within the \
                         grace window — treating as failed. The coins were not moved.",
                    ),
                    None,
                )?;
                // Mirrors the `dropped` path: never definitively landed, so
                // the coins were never actually spent — free the reservation.
                db::queries::release_reserved_utxos_for_draft(&conn, id)?;
                n_fail += 1;
            }
        }
        for id in &maybe_spent_elsewhere {
            if db::queries::draft_updated_age_secs(&conn, id)? >= EVICTION_GRACE_SECS {
                let note = drafts
                    .iter()
                    .find(|d| &d.id == id)
                    .map(spent_elsewhere_note)
                    .unwrap_or_else(|| SPENT_ELSEWHERE.to_string());
                db::queries::update_tx_draft_status(
                    &conn,
                    id,
                    DraftStatus::Dropped,
                    Some(&note),
                    None,
                )?;
                // Its coins are spent: the reservation holds nothing.
                db::queries::release_reserved_utxos_for_draft(&conn, id)?;
                n_drop += 1;
            }
        }
        (
            confirmed_updates.len(),
            n_drop,
            reverted.len(),
            promoted_broadcasted.len(),
            n_fail,
        )
    };

    Ok(serde_json::json!({
        "walletProfileId": profile_id,
        "nodeReachable": true,
        "checked": drafts.len() + released.len(),
        "revived": revived,
        "confirmed": n_conf,
        "dropped": n_drop,
        "reverted": n_revert,
        "promoted": n_promote,
        "failed": n_fail,
    }))
}

/// Read cached balances for a profile (or the active profile) without touching
/// the node. Returns zeros when no profile is active.
#[tauri::command]
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn get_wallet_balances(
    state: State<'_, AppState>,
    wallet_profile_id: Option<String>,
) -> Result<serde_json::Value, AppError> {
    let conn = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
    let id = match wallet_profile_id {
        Some(id) => id,
        None => db::queries::get_active_profile_id(&conn)?,
    };
    if id.is_empty() {
        return Ok(serde_json::json!({
            "liquidDoos": 0, "nameControlDoos": 0, "nameLockupDoos": 0,
            "immatureDoos": 0, "immatureInBlocks": null, "totalDoos": 0
        }));
    }
    let profile = db::queries::get_wallet_profile(&conn, &id)?
        .ok_or_else(|| AppError::NotFound(format!("wallet profile {id}")))?;
    let network = derivation::network_from_profile(&profile.network)?;
    let b = sync::compute_balances(&conn, &id, network)?;
    Ok(serde_json::json!({
        "liquidDoos": b.liquid,
        "nameControlDoos": b.name_control,
        "nameLockupDoos": b.name_lockup,
        "immatureDoos": b.immature,
        "immatureInBlocks": b.immature_in_blocks,
        "totalDoos": b.total(),
    }))
}

/// Whether `session` is unlocked AND belongs to `active_id`: one wallet's
/// unlocked signer never counts for another profile. An expired session is
/// locked by the check (its key dropped).
pub(crate) fn signer_unlocked_for(
    session: Option<&mut crate::noncustodial::session::SignerSession>,
    active_id: &str,
) -> bool {
    session.is_some_and(|s| s.is_unlocked() && s.wallet_profile_id() == active_id)
}

/// Whether the active profile can sign right now. A Ledger profile has no
/// local signer session to unlock — the device signs each transaction on
/// demand — so it is always ready; every other kind needs its session.
pub(crate) fn signer_ready_for(
    session: Option<&mut crate::noncustodial::session::SignerSession>,
    active_id: &str,
    profile_kind: Option<&str>,
) -> bool {
    profile_kind == Some("ledger_hardware") || signer_unlocked_for(session, active_id)
}

/// Report non-custodial write capability: writes require an unlocked signer AND
/// a broadcaster-capable node source. The frontend gates spend actions on this.
#[tauri::command]
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn get_write_capability(
    state: State<'_, AppState>,
) -> Result<crate::providers::WriteCapability, AppError> {
    let (active_id, active_kind) = {
        let conn = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
        let id = db::queries::get_active_profile_id(&conn)?;
        let kind = db::queries::get_wallet_profile(&conn, &id)?.map(|p| p.kind);
        (id, kind)
    };
    let signer_unlocked = {
        let mut slot = state
            .signer
            .lock()
            .map_err(|e| AppError::Lock(e.to_string()))?;
        signer_ready_for(slot.as_mut(), &active_id, active_kind.as_deref())
    };
    let (source, allow_remote, settings, expected_network, effective_url, client_opt) = {
        let conn = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
        let settings = db::queries::get_settings(&conn)?;
        // Per-profile node override routing (ADR-001): if an active profile
        // exists, use its effective node config (override -> global -> default).
        // Otherwise fall back to global settings (no profile = no override).
        let (source, effective_url, client_opt) = match active_profile(&conn) {
            Ok(profile) => {
                match crate::noncustodial::node_config::effective_node_config_for_profile(
                    &conn,
                    &profile.id,
                ) {
                    Ok(cfg) => {
                        let client = NodeRpcClient::for_profile(&conn, &profile.id).ok();
                        (cfg.chain_source, cfg.node_rpc_url, client)
                    }
                    Err(_) => (
                        ChainSource::from_settings(&settings),
                        "your node".to_string(),
                        None,
                    ),
                }
            }
            Err(_) => (
                ChainSource::from_settings(&settings),
                "your node".to_string(),
                None,
            ),
        };
        let allow_remote = crate::noncustodial::rpc::remote_broadcast_allowed(&settings);
        // Returned, not swallowed. `Ok(None)` already means "no profile to
        // compare against" and leaves the chain check permissive by design; a
        // DB failure reaching the same `None` would report a wallet as ready to
        // send through a node whose chain was never compared.
        let expected_network = db::queries::get_active_profile_network(&conn)?;
        (
            source,
            allow_remote,
            settings,
            expected_network,
            effective_url,
            client_opt,
        )
    };
    // Use the client resolved from the active profile's effective config if
    // available; otherwise fall back to global settings.
    let client = client_opt.unwrap_or_else(|| NodeRpcClient::from_settings(&settings));
    // The same question `rpc::broadcast_gates` asks, so a send it would refuse
    // is not offered for signing first.
    // Light mode (spec 2026-12-07 R6): the app's own SPV node with the
    // profile's watch-only wallet sends like the local full node.
    let light = client.spv_wallet().cloned();
    let mut cap = crate::providers::WriteCapability::evaluate(
        signer_unlocked,
        if light.is_some() {
            ChainSource::LocalNode
        } else {
            crate::noncustodial::rpc::send_source(source, client.node_url())
        },
        allow_remote,
    );

    // SPV mode is explicitly read-only — override whatever the signer evaluated
    // with a clear SPV-specific message. This must run before the generic
    // "broadcaster_available" check so the SPV-specific reason is shown.
    let network = expected_network
        .as_deref()
        .and_then(crate::noncustodial::network::Network::from_str_opt);
    let node_mode = crate::noncustodial::rpc::resolve_node_mode_for(&settings, network);
    if node_mode.is_spv() && light.is_none() {
        cap.broadcaster_available = false;
        cap.can_write = false;
        cap.reason = Some(
            "An SPV node on another machine cannot send: light mode sends only through the SPV node on this computer. Choose \"Light mode\" or \"Local full node\" under Settings → Connections → Chain source."
                .to_string(),
        );
        return Ok(cap);
    }

    // Writes also need the node reachable, fully synced, AND address-indexed (the
    // wallet learns its spendable + name-owner coins via getcoinsbyaddress). If
    // any is missing, downgrade to read-only with a precise, actionable reason.
    if cap.can_write {
        let node_url = effective_url.as_str();
        apply_node_write_probe_with_client(
            &client,
            &mut cap,
            node_url,
            expected_network.as_deref(),
        )
        .await;
    }
    if cap.can_write {
        if let Some(wallet) = &light {
            apply_light_wallet_probe(wallet, &mut cap).await;
        }
    }
    Ok(cap)
}

/// Light mode needs the profile's watch-only wallet on the SPV node, which the
/// first light-mode sync creates (spec 2026-12-07 R6).
pub const LIGHT_WALLET_MISSING_REASON: &str = "Light mode is not set up for this wallet yet: Sync once so your SPV node starts following its addresses.";

async fn apply_light_wallet_probe(
    wallet: &crate::noncustodial::spv_wallet::SpvWallet,
    cap: &mut crate::providers::WriteCapability,
) {
    let reason = match wallet.exists().await {
        Ok(true) => return,
        Ok(false) => LIGHT_WALLET_MISSING_REASON.to_string(),
        Err(e) => format!("Light mode could not read this wallet on your SPV node: {e}"),
    };
    cap.broadcaster_available = false;
    cap.can_write = false;
    cap.reason = Some(reason);
}

/// Client-injected node write-capability probe for [`get_write_capability`].
/// Given a capability that is currently `can_write == true`, verifies the node
/// is reachable, fully synced, and address-indexed — downgrading `cap` to
/// read-only with a precise, actionable reason if any check fails. No-op when
/// `cap.can_write` is already false. Testable against a mock.
pub(crate) async fn apply_node_write_probe_with_client(
    client: &dyn crate::noncustodial::node_rpc::NodeRpc,
    cap: &mut crate::providers::WriteCapability,
    node_url: &str,
    expected_network: Option<&str>,
) {
    if !cap.can_write {
        return;
    }
    match client.get_blockchain_info().await {
        Err(_) => {
            cap.broadcaster_available = false;
            cap.can_write = false;
            cap.reason = Some(format!("Start your local node ({node_url}) to send."));
        }
        Ok(info) => {
            // Wrong chain first: a regtest node is 100% synced and fully
            // indexed, so every later check would pass and the UI would show a
            // green "ready to send" for a node that cannot accept our
            // transactions. Report the real problem instead of a sync percentage.
            let chain_mismatch = crate::noncustodial::network::network_check(
                expected_network,
                info.chain.as_deref(),
            ) == Some(false);
            // "Synced" = applied blocks caught up to the best known header; see
            // `chain_synced` for why the tip decides and verificationprogress
            // only corroborates. No metadata at all counts as synced (regtest).
            let synced = info.is_synced(/* assume_when_unknown */ true);
            if chain_mismatch {
                let reported = info.chain.as_deref().unwrap_or("unknown");
                let expected = expected_network.unwrap_or("unknown");
                cap.broadcaster_available = false;
                cap.can_write = false;
                cap.reason = Some(format!(
                    "Your node is on {reported} but this wallet is {expected}. Point it at a {expected} node under Settings → Connections."
                ));
            } else if !synced {
                let pct = match info.verification_progress {
                    Some(p) => (p * 100.0).floor() as i64,
                    None => match info.headers {
                        Some(h) if h > 0 => {
                            ((info.blocks as f64 / h as f64) * 100.0).floor() as i64
                        }
                        _ => 0,
                    },
                };
                cap.can_write = false;
                cap.reason = Some(format!(
                    "Your local node is still syncing ({pct}%). On-chain sends and transfers need a fully-synced node."
                ));
            } else {
                // hsd without `--index-address` lists no coins and never says
                // so, so the node's own report decides; one that cannot be
                // read is not known to have the index, and the reason says
                // the status was not read. An hsd older than 7.0 reports no
                // indexes at all: its remedy is the update.
                match crate::noncustodial::node_rpc::node_indexes(client).await {
                    Ok(indexes) if indexes.address => {}
                    Err(AppError::Rpc(msg))
                        if msg == crate::noncustodial::node_rpc::NODE_INDEXES_UNREPORTED =>
                    {
                        cap.can_write = false;
                        cap.reason = Some(
                            "Your node doesn't report its indexes (hsd older than 7.0) — update hsd to 7.0 or newer to send."
                                .to_string(),
                        );
                    }
                    Ok(_) => {
                        cap.can_write = false;
                        cap.reason = Some(
                            "Your node isn't address-indexed — restart hsd with address indexing (Settings › Node & tray) and let it finish syncing."
                                .to_string(),
                        );
                    }
                    Err(e) => {
                        eprintln!("write probe: the node's status was not read: {e}");
                        cap.can_write = false;
                        cap.reason = Some(NODE_STATUS_UNREAD_REASON.to_string());
                    }
                }
            }
        }
    }
}

/// The write probe's reason when the node's `GET /` could not be read (a
/// transport error, an HTTP error, a body that is not JSON, or a reply
/// without both index flags as booleans): whether it has the address index
/// is unknown, so no sends.
pub const NODE_STATUS_UNREAD_REASON: &str = "Your node's status couldn't be read, so whether it has the address index is unknown — check that hsd is running and reachable, then Refresh.";

/// Discard a draft that hasn't been broadcast, releasing any coins it had
/// reserved (I3) so a later draft can spend them. Refuses to delete a draft
/// that already reached the chain (`broadcasted`/`confirmed`).
#[tauri::command]
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn delete_tx_draft(state: State<'_, AppState>, draft_id: String) -> Result<(), AppError> {
    let conn = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
    db::queries::delete_tx_draft(&conn, &draft_id)
}

/// Explicitly release a draft's coin reservation (I3) WITHOUT deleting the
/// draft row — e.g. the user wants to abandon a stuck/failed build and let
/// its coins be picked up by a new one, while keeping the old draft around
/// for history. A no-op if the draft holds no reservation. Unlike
/// [`delete_tx_draft`] this never refuses based on status: releasing a
/// reservation is harmless even for a `broadcasted`/`confirmed` draft (by
/// then the coin is normally already excluded from selection via
/// `spent_by_txid`, so this is inert in practice).
#[tauri::command]
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn release_tx_draft_reservation(
    state: State<'_, AppState>,
    draft_id: String,
) -> Result<serde_json::Value, AppError> {
    let conn = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
    let released = db::queries::release_reserved_utxos_for_draft(&conn, &draft_id)?;
    Ok(serde_json::json!({ "draftId": draft_id, "coinsReleased": released }))
}

/// List drafts for a profile (or the active profile).
#[tauri::command]
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn list_tx_drafts(
    state: State<'_, AppState>,
    wallet_profile_id: Option<String>,
) -> Result<Vec<TxDraftSummary>, AppError> {
    let conn = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
    let id = match wallet_profile_id {
        Some(id) => id,
        None => db::queries::get_active_profile_id(&conn)?,
    };
    if id.is_empty() {
        return Ok(Vec::new());
    }
    db::queries::list_tx_drafts(&conn, &id)
}

#[cfg(test)]
mod confirm_tests {
    use super::*;

    /// The plan a send draft stores, Max or not.
    fn send_params(max: bool) -> String {
        serde_json::to_string(&SendBuildParams {
            to_address: "hs1qexampleaddr".into(),
            amount_doos: 2_500_000,
            change_address: "hs1qchange".into(),
            rate_per_byte: 1,
            account: 0,
            network: "main".into(),
            max,
        })
        .unwrap()
    }

    /// Build a `TxDraftRow` with the given action + summary; a send carries
    /// its send plan, other fields are placeholder values the confirmation
    /// payload never reads.
    fn draft(action: &str, summary_json: &str) -> db::queries::TxDraftRow {
        db::queries::TxDraftRow {
            id: "d1".to_string(),
            wallet_profile_id: "p1".to_string(),
            action: action.to_string(),
            unsigned_tx_hex: String::new(),
            signed_tx_hex: None,
            signing_inputs_json: if action == "send_hns" {
                send_params(false)
            } else {
                "{}".to_string()
            },
            summary_json: summary_json.to_string(),
            status: DraftStatus::Draft,
            error_message: None,
            txid: None,
            confirmation_height: None,
            created_at: "now".to_string(),
        }
    }

    fn summary_json(s: &TxSummary) -> String {
        serde_json::to_string(s).unwrap()
    }

    fn base_summary(action: &str) -> TxSummary {
        TxSummary {
            action: action.to_string(),
            send_total_doos: 0,
            fee_doos: 0,
            change_doos: 0,
            input_total_doos: 0,
            num_inputs: 0,
            recipient_address: None,
            txid: None,
            warnings: Vec::new(),
        }
    }

    /// Find the value string for a given label in the rows array.
    fn value_for<'a>(details: &'a serde_json::Value, label: &str) -> Option<&'a str> {
        details["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["label"] == label)
            .and_then(|r| r["value"].as_str())
    }

    #[test]
    fn confirm_details_for_send_hns_shows_to_amount_fee_total_txid() {
        let mut s = base_summary("send_hns");
        s.send_total_doos = 2_500_000;
        s.fee_doos = 10_000;
        s.recipient_address = Some("hs1qexampleaddr".to_string());
        s.txid = Some("abc123".to_string());
        let details = confirm_details_for_draft(&draft("send_hns", &summary_json(&s))).unwrap();

        assert_eq!(value_for(&details, "Action"), Some("Send HNS"));
        assert_eq!(value_for(&details, "To"), Some("hs1qexampleaddr"));
        assert_eq!(value_for(&details, "Amount"), Some("2.500000 HNS"));
        assert_eq!(value_for(&details, "Fee"), Some("0.010000 HNS"));
        assert_eq!(
            value_for(&details, "Total leaving this wallet"),
            Some("2.510000 HNS")
        );
        assert_eq!(value_for(&details, "Txid"), Some("abc123"));
        assert_eq!(value_for(&details, "Warning"), None);
    }

    /// A Max send says it sweeps the wallet, with the number of coins it
    /// spends: the amount alone does not tell the user that.
    #[test]
    fn confirm_details_for_a_max_send_says_it_sends_everything() {
        let mut s = base_summary("send_hns");
        s.send_total_doos = 7_000_000;
        s.num_inputs = 3;
        s.recipient_address = Some("hs1qexampleaddr".to_string());
        s.txid = Some("abc123".to_string());
        let mut d = draft("send_hns", &summary_json(&s));
        d.signing_inputs_json = send_params(true);
        let details = confirm_details_for_draft(&d).unwrap();
        assert_eq!(
            value_for(&details, "Warning"),
            Some("This sends everything this wallet can spend: all 3 of its coins, less the fee.")
        );
    }

    /// A name action's rows come from its plan: a draft without a readable
    /// plan is refused, never shown with the summary's numbers alone.
    #[test]
    fn confirm_details_refuses_a_name_action_without_its_plan() {
        let mut s = base_summary("register");
        s.fee_doos = 5_000;
        s.txid = Some("abc".into());
        let mut json: serde_json::Value = serde_json::to_value(&s).unwrap();
        json["name"] = serde_json::json!("alice");
        let err = confirm_details_for_draft(&draft("register", &json.to_string())).unwrap_err();
        assert!(
            err.to_string()
                .starts_with("corrupted draft: unreadable plan"),
            "{err}"
        );
    }

    /// The secure window is where the user checks the fee before signing:
    /// a summary it cannot read is refused, never shown as a zero fee.
    #[test]
    fn confirm_details_refuses_a_malformed_summary() {
        for summary in ["this is not json", r#"{"action":"send_hns"}"#] {
            assert!(
                confirm_details_for_draft(&draft("send_hns", summary)).is_err(),
                "{summary}"
            );
        }
    }

    #[test]
    fn confirm_details_includes_warnings_as_rows() {
        let mut s = base_summary("send_hns");
        s.recipient_address = Some("hs1qexampleaddr".to_string());
        s.txid = Some("abc123".to_string());
        s.warnings = vec!["dust output".to_string(), "high fee".to_string()];
        let details = confirm_details_for_draft(&draft("send_hns", &summary_json(&s))).unwrap();
        let warnings: Vec<&str> = details["rows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["label"] == "Warning")
            .map(|r| r["value"].as_str().unwrap())
            .collect();
        assert_eq!(warnings, vec!["dust output", "high fee"]);
    }

    #[test]
    fn confirm_details_refuses_an_unreadable_speed_up_summary() {
        let err = confirm_details_for_draft(&draft(SPEED_UP_ACTION, r#"{"action":"speed_up"}"#))
            .unwrap_err();
        assert!(
            err.to_string()
                .starts_with("corrupted draft: unreadable summary"),
            "{err}"
        );
    }

    /// A foreign listing with a market fee but no price: the fee is shown
    /// without a percentage (never a made-up one), and with no fee address
    /// there is no "Market fee to" row.
    #[test]
    fn purchase_fee_without_a_price_or_address_shows_the_bare_fee() {
        let s = PurchaseSummary {
            action: PURCHASE_ACTION.to_string(),
            name: "dexreviews".into(),
            price_doos: 0,
            market_fee_doos: 50_000,
            market_fee_address: None,
            fee_doos: 1_000,
            total_doos: 51_000,
            send_total_doos: 50_000,
            change_doos: 0,
            input_total_doos: 51_000,
            num_inputs: 1,
            recipient_address: "hs1qseller".into(),
            payment_address: "hs1qseller".into(),
            destination_address: "hs1qours".into(),
            finalize_wait: "after a finalize".into(),
            txid: "ab".into(),
            warnings: Vec::new(),
        };
        let details =
            confirm_details_for_draft(&draft(PURCHASE_ACTION, &serde_json::to_string(&s).unwrap()))
                .unwrap();
        assert_eq!(value_for(&details, "Market fee"), Some("0.050000 HNS"));
        assert_eq!(value_for(&details, "Market fee to"), None);
    }

    #[test]
    fn a_deadline_beyond_the_calendar_is_shown_as_unix_time() {
        assert_eq!(deadline_text(i64::MAX), format!("{} (unix time)", i64::MAX));
        assert_eq!(deadline_text(0), "1970-01-01 00:00 UTC");
    }
}

#[cfg(test)]
mod pure_helper_tests {
    //! Unit tests for the pure (non-async, non-Tauri-command, no-State)
    //! helpers in this module: `random_id`, `change_address`,
    //! `session_ttl_ms`, `compute_send_summary`,
    //! `confirm_details_for_draft` branches, and
    //! `local_txid_from_summary`.
    use super::*;
    use crate::noncustodial::actions::{DraftPlan, PlanInput, PlanOutput};
    use crate::noncustodial::hd::ExtendedPubKey;

    /// My listings offers Send for a draft never sent and for one whose send
    /// the node may not hold (`commands/shakedex.rs::pending_send`): each of
    /// those statuses is one `broadcast_tx_draft` sends again.
    #[test]
    fn every_status_my_listings_offers_to_send_is_sendable() {
        for status in db::queries::UNSENT_STATUSES
            .into_iter()
            .chain([DraftStatus::BroadcastPending])
        {
            assert!(refuse_unless_sendable(status).is_ok(), "{status}");
        }
        for status in [
            DraftStatus::Broadcasted,
            DraftStatus::Confirmed,
            DraftStatus::Failed,
            DraftStatus::Dropped,
        ] {
            assert!(refuse_unless_sendable(status).is_err(), "{status}");
        }
    }

    /// Deterministic test-only account xpub (mirrors the helper in
    /// `ledger_signing_guards_tests` — kept local because that one is
    /// private to its module).
    fn test_xpub() -> ExtendedPubKey {
        let seed = crate::noncustodial::hd::seed_from_mnemonic(
            "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about",
            "",
        )
        .unwrap();
        let master = crate::noncustodial::hd::ExtendedPrivKey::from_seed(&seed).unwrap();
        ExtendedPubKey::from_priv(&master)
    }

    fn plan_input(value: u64) -> PlanInput {
        PlanInput {
            txid: "0000000000000000000000000000000000000000000000000000000000000000".to_string(),
            vout: 0,
            value,
            branch: 0,
            child_index: 0,
            sighash_type: 1,
            sequence: crate::noncustodial::actions::FINAL_SEQUENCE,
            foreign_witness_hex: None,
            lock_key_name: None,
        }
    }

    fn plan_output(value: u64, address: &str) -> PlanOutput {
        PlanOutput {
            value,
            address: address.to_string(),
            covenant_type: 0,
            covenant_items_hex: Vec::new(),
        }
    }

    fn build_plan(
        inputs: Vec<PlanInput>,
        outputs: Vec<PlanOutput>,
        change_output_index: Option<usize>,
    ) -> DraftPlan {
        DraftPlan {
            version: 0,
            locktime: 0,
            account: 0,
            network: "mainnet".to_string(),
            inputs,
            outputs,
            change_output_index,
        }
    }

    // ---------- random_id --------------------------------------------------

    #[test]
    fn random_id_is_32_lowercase_hex_chars() {
        let id = random_id();
        assert_eq!(id.len(), 32, "random_id should be 16 bytes hex-encoded");
        assert!(
            id.chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
            "random_id should be lowercase hex only, got {id:?}"
        );
    }

    #[test]
    fn random_id_produces_distinct_values() {
        // With 128 bits of entropy the collision probability is astronomical;
        // a matching pair is a real bug (e.g. seeded/deterministic RNG).
        let a = random_id();
        let b = random_id();
        assert_ne!(a, b);
    }

    // ---------- change_address --------------------------------------------

    #[test]
    fn change_address_derives_bech32_hs1q_from_xpub_string() {
        // Round-trip: serialize the test xpub to base58check, hand it to
        // `change_address` as the string form the rest of the code stores,
        // then verify it matches the direct derivation of branch=1, index=0.
        let xpub = test_xpub();
        let xpub_str = xpub.to_base58check(Network::Main);
        let addr = change_address(Network::Main, &xpub_str).unwrap();
        let expected = derivation::derive_one(Network::Main, &xpub, derivation::BRANCH_CHANGE, 0)
            .unwrap()
            .address;
        assert_eq!(addr, expected);
        assert!(
            addr.starts_with("hs1q"),
            "expected mainnet bech32 change address, got {addr}"
        );
    }

    #[test]
    fn change_address_rejects_garbage_xpub() {
        let err = change_address(Network::Main, "not-a-valid-xpub").unwrap_err();
        // Any error kind is fine — this asserts we don't silently succeed or
        // panic when the xpub can't be parsed.
        let _ = format!("{err:?}");
    }

    // ---------- compute_send_summary --------------------------------------

    #[test]
    fn compute_send_summary_with_change_output() {
        // 1 input of 10_000, two outputs: 6_000 to recipient + 3_500 change,
        // fee = 500.
        let plan = build_plan(
            vec![plan_input(10_000)],
            vec![
                plan_output(6_000, "hs1qrecipient"),
                plan_output(3_500, "hs1qchange"),
            ],
            Some(1),
        );
        let s = compute_send_summary(&plan, "txid-abc".to_string(), "hs1qrecipient".to_string())
            .unwrap();
        assert_eq!(s.action, "send_hns");
        assert_eq!(s.input_total_doos, 10_000);
        assert_eq!(s.change_doos, 3_500);
        assert_eq!(s.send_total_doos, 6_000);
        assert_eq!(s.fee_doos, 500);
        assert_eq!(s.num_inputs, 1);
        assert_eq!(s.recipient_address.as_deref(), Some("hs1qrecipient"));
        assert_eq!(s.txid.as_deref(), Some("txid-abc"));
        assert!(s.warnings.is_empty());
    }

    #[test]
    fn compute_send_summary_without_change_output() {
        // No change index → change_doos = 0, send_total = output_total.
        let plan = build_plan(
            vec![plan_input(1_000), plan_input(2_000)],
            vec![plan_output(2_800, "hs1qrecipient")],
            None,
        );
        let s =
            compute_send_summary(&plan, "txid-x".to_string(), "hs1qrecipient".to_string()).unwrap();
        assert_eq!(s.input_total_doos, 3_000);
        assert_eq!(s.change_doos, 0);
        assert_eq!(s.send_total_doos, 2_800);
        assert_eq!(s.fee_doos, 200);
        assert_eq!(s.num_inputs, 2);
    }

    #[test]
    fn compute_send_summary_change_index_out_of_range_treated_as_zero_change() {
        // change_output_index points past the end of `outputs` → the
        // `.and_then(...)` returns None and change_doos falls back to 0.
        // This guards the `unwrap_or(0)` branch.
        let plan = build_plan(
            vec![plan_input(1_500)],
            vec![plan_output(1_000, "hs1qrecipient")],
            Some(99),
        );
        let s = compute_send_summary(&plan, "t".to_string(), "hs1qrecipient".to_string()).unwrap();
        assert_eq!(s.change_doos, 0);
        assert_eq!(s.send_total_doos, 1_000);
        assert_eq!(s.fee_doos, 500);
    }

    #[test]
    fn compute_send_summary_errors_when_outputs_exceed_inputs() {
        // Corrupted-draft guard: outputs > inputs would overflow the u64 fee,
        // so `checked_sub` must return an error rather than wrap.
        let plan = build_plan(
            vec![plan_input(1_000)],
            vec![plan_output(2_000, "hs1qrecipient")],
            None,
        );
        let err =
            compute_send_summary(&plan, "t".to_string(), "hs1qrecipient".to_string()).unwrap_err();
        match err {
            AppError::Other(msg) => assert!(
                msg.contains("output_total exceeds input_total"),
                "expected corrupted-draft message, got {msg}"
            ),
            other => panic!("expected AppError::Other, got {other:?}"),
        }
    }

    // ---------- confirm_details_for_draft: extra branches -----------------

    fn draft_with(action: &str, summary_json: &str) -> db::queries::TxDraftRow {
        db::queries::TxDraftRow {
            id: "d1".to_string(),
            wallet_profile_id: "p1".to_string(),
            action: action.to_string(),
            unsigned_tx_hex: String::new(),
            signed_tx_hex: None,
            signing_inputs_json: "{}".to_string(),
            summary_json: summary_json.to_string(),
            status: DraftStatus::Draft,
            error_message: None,
            txid: None,
            confirmation_height: None,
            created_at: "now".to_string(),
        }
    }

    /// A send whose summary lacks its recipient or its txid is refused: the
    /// window never shows a send without saying where it goes and which
    /// transaction is signed.
    #[test]
    fn confirm_details_refuses_a_send_without_its_recipient_or_txid() {
        let params = serde_json::to_string(&SendBuildParams {
            to_address: "hs1qexampleaddr".into(),
            amount_doos: 1_500_000,
            change_address: "hs1qchange".into(),
            rate_per_byte: 1,
            account: 0,
            network: "main".into(),
            max: false,
        })
        .unwrap();
        for (to, txid) in [(None, Some("abc")), (Some("hs1qexampleaddr"), None)] {
            let s = TxSummary {
                action: "send_hns".to_string(),
                send_total_doos: 1_500_000,
                fee_doos: 2_000,
                change_doos: 0,
                input_total_doos: 0,
                num_inputs: 0,
                recipient_address: to.map(str::to_string),
                txid: txid.map(str::to_string),
                warnings: Vec::new(),
            };
            let mut d = draft_with("send_hns", &serde_json::to_string(&s).unwrap());
            d.signing_inputs_json = params.clone();
            let err = confirm_details_for_draft(&d).unwrap_err();
            assert!(
                err.to_string()
                    .starts_with("corrupted draft: a send without its"),
                "{err}"
            );
        }
    }

    /// The last check before a signed transaction is stored: its txid must be
    /// the reviewed one, whatever the signer returned.
    #[test]
    fn ensure_signed_is_reviewed_refuses_a_transaction_of_another_txid() {
        let mut tx = crate::noncustodial::tx::Transaction::new();
        tx.locktime = 7;
        let hex_tx = hex::encode(tx.serialize());
        let ok = serde_json::json!({ "txid": tx.txid() }).to_string();
        assert!(ensure_signed_is_reviewed(&hex_tx, &ok).is_ok());
        let other = serde_json::json!({ "txid": "00".repeat(32) }).to_string();
        let err = ensure_signed_is_reviewed(&hex_tx, &other).unwrap_err();
        assert!(
            err.to_string().contains("not the one you reviewed"),
            "{err}"
        );
        assert!(ensure_signed_is_reviewed(&hex_tx, "{}").is_err());
        assert!(ensure_signed_is_reviewed("zz", &ok).is_err());
    }

    // ---------- local_txid_from_summary -----------------------------------

    #[test]
    fn local_txid_from_summary_returns_txid_when_present() {
        let json = serde_json::json!({ "txid": "deadbeef", "other": 1 }).to_string();
        assert_eq!(local_txid_from_summary(&json), Some("deadbeef".to_string()));
    }

    #[test]
    fn local_txid_from_summary_none_when_txid_field_missing() {
        let json = serde_json::json!({ "other": "x" }).to_string();
        assert_eq!(local_txid_from_summary(&json), None);
    }

    #[test]
    fn local_txid_from_summary_none_when_txid_is_not_a_string() {
        // Field present but wrong shape → `.as_str()` returns None.
        let json = serde_json::json!({ "txid": 123 }).to_string();
        assert_eq!(local_txid_from_summary(&json), None);
    }

    #[test]
    fn local_txid_from_summary_none_when_json_is_invalid() {
        assert_eq!(local_txid_from_summary("not { valid json"), None);
    }

    #[test]
    fn output_names_from_pairs_keeps_each_index_with_its_name() {
        // The Ledger parse-mode builder is told which output carries which
        // name; pairing them by position is the whole job, and getting it
        // wrong labels a covenant on the device with another output's name.
        let out =
            output_names_from_pairs(&[(0, "example".to_string()), (2, "another".to_string())]);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].output_index, 0);
        assert_eq!(out[0].name, "example");
        assert_eq!(out[1].output_index, 2);
        assert_eq!(out[1].name, "another");
    }

    #[test]
    fn output_names_from_pairs_maps_an_empty_slice_to_an_empty_vec() {
        assert!(output_names_from_pairs(&[]).is_empty());
    }

    // ---------- explain_shortfall ------------------------------------------

    const SHORT: &str = "insufficient funds to cover amount and fee";

    /// A regtest profile `p1` holding one coin of `value` doos at its first
    /// receive address; `coinbase` makes it a fresh, immature coinbase.
    fn shortfall_db(value: u64, coinbase: bool) -> rusqlite::Connection {
        let (conn, _) = crate::tests::command_helpers::mnemonic_profile_db(Network::Regtest);
        let addr: String = conn
            .query_row(
                "SELECT address FROM derived_addresses
                 WHERE wallet_profile_id = 'p1' AND branch = 0 AND child_index = 0",
                [],
                |r| r.get(0),
            )
            .unwrap();
        crate::tests::command_helpers::insert_liquid_coin(&conn, 0xab, &addr, "00", value);
        if coinbase {
            conn.execute("UPDATE tracked_utxos SET coinbase = 1, height = 100", [])
                .unwrap();
        }
        conn
    }

    fn short() -> AppError {
        AppError::InvalidInput(SHORT.to_string())
    }

    #[test]
    fn explain_shortfall_names_immature_coinbase_that_would_cover_the_send() {
        let conn = shortfall_db(5_000_000, true);
        let err = explain_shortfall(&conn, "p1", Network::Regtest, 1_000_000, &[], short());
        match err {
            AppError::InvalidInput(m) => {
                assert!(
                    m.starts_with("insufficient mature funds: 5000000 doos"),
                    "{m}"
                )
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn explain_shortfall_keeps_the_plain_message_without_immature_value() {
        let conn = shortfall_db(5_000_000, false);
        let err = explain_shortfall(&conn, "p1", Network::Regtest, 9_000_000, &[], short());
        assert!(matches!(err, AppError::InvalidInput(m) if m == SHORT));
    }

    /// A coin of `value` held by a sent draft, plus optionally an immature one.
    fn held_coin_db(value: u64, immature: bool) -> rusqlite::Connection {
        let conn = shortfall_db(value, false);
        conn.execute(
            "INSERT INTO wallet_tx_drafts
                (id, wallet_profile_id, action, unsigned_tx_hex, signing_inputs_json, summary_json, status)
             VALUES ('sent', 'p1', 'send', 'deadbeef', '[]', '{}', 'broadcasted')",
            [],
        )
        .unwrap();
        conn.execute("UPDATE tracked_utxos SET reserved_by_draft_id = 'sent'", [])
            .unwrap();
        if immature {
            let addr: String = conn
                .query_row("SELECT address FROM tracked_utxos LIMIT 1", [], |r| {
                    r.get(0)
                })
                .unwrap();
            crate::tests::command_helpers::insert_liquid_coin(&conn, 0xcd, &addr, "00", 7_000_000);
            conn.execute(
                "UPDATE tracked_utxos SET coinbase = 1, height = 100 WHERE value_doos = 7000000",
                [],
            )
            .unwrap();
        }
        conn
    }

    #[test]
    fn explain_shortfall_names_coins_held_by_sent_transactions() {
        let conn = held_coin_db(5_000_000, false);
        let err = explain_shortfall(&conn, "p1", Network::Regtest, 1_000_000, &[], short());
        assert!(
            matches!(&err, AppError::InvalidInput(m) if m.starts_with("insufficient free coins")),
            "{err:?}"
        );
    }

    #[test]
    fn explain_shortfall_prefers_immature_coinbase_that_covers_the_send() {
        let conn = held_coin_db(5_000_000, true);
        let err = explain_shortfall(&conn, "p1", Network::Regtest, 1_000_000, &[], short());
        assert!(
            matches!(&err, AppError::InvalidInput(m) if m.starts_with("insufficient mature funds")),
            "{err:?}"
        );
    }

    #[test]
    fn explain_shortfall_passes_other_errors_through() {
        let conn = shortfall_db(5_000_000, true);
        let err = explain_shortfall(
            &conn,
            "p1",
            Network::Regtest,
            1_000_000,
            &[],
            AppError::Rpc("boom".into()),
        );
        assert!(matches!(err, AppError::Rpc(m) if m == "boom"));
        let err = explain_shortfall(
            &conn,
            "p1",
            Network::Regtest,
            1_000_000,
            &[],
            AppError::InvalidInput("send amount must be greater than zero".into()),
        );
        assert!(matches!(err, AppError::InvalidInput(m) if m.starts_with("send amount")));
    }

    #[test]
    fn explain_shortfall_keeps_the_message_when_balances_cannot_be_read() {
        // No schema: the balance lookup fails and only improves nothing.
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        let err = explain_shortfall(&conn, "p1", Network::Regtest, 1_000_000, &[], short());
        assert!(matches!(err, AppError::InvalidInput(m) if m == SHORT));
    }

    // ---------- TxIndexProbe -----------------------------------------------

    use crate::tests::mock_node_rpc::{MockNodeRpc, RpcCall};

    fn block_hash_calls(rpc: &MockNodeRpc) -> usize {
        rpc.calls()
            .iter()
            .filter(|c| matches!(c, RpcCall::BlockHash(_)))
            .count()
    }

    #[tokio::test]
    async fn tx_index_probe_asks_the_node_once_per_refresh() {
        let rpc = MockNodeRpc::new()
            .with_block_hash("aa".repeat(32))
            .with_block(serde_json::json!({ "tx": [{ "txid": "cb".repeat(32) }] }))
            .with_raw_transaction(serde_json::json!({ "txid": "cb".repeat(32) }));
        let mut probe = TxIndexProbe::default();
        assert_eq!(probe.get(&rpc, 120).await, Some(true));
        assert_eq!(probe.get(&rpc, 121).await, Some(true));
        assert_eq!(block_hash_calls(&rpc), 1);
    }

    #[tokio::test]
    async fn tx_index_probe_remembers_an_unknown_answer_too() {
        let rpc = MockNodeRpc::new().with_block_hash_err("node down");
        let mut probe = TxIndexProbe::default();
        assert_eq!(probe.get(&rpc, 120).await, None);
        assert_eq!(probe.get(&rpc, 120).await, None);
        assert_eq!(
            block_hash_calls(&rpc),
            1,
            "an unknown answer is not re-asked"
        );
    }

    // ---------- spent_elsewhere_note ---------------------------------------

    #[test]
    fn a_speed_up_child_with_an_unreadable_summary_gets_the_plain_note() {
        let d = db::queries::TxDraftRow {
            id: "c1".to_string(),
            wallet_profile_id: "p1".to_string(),
            action: SPEED_UP_ACTION.to_string(),
            unsigned_tx_hex: String::new(),
            signed_tx_hex: None,
            signing_inputs_json: "{}".to_string(),
            summary_json: "not json".to_string(),
            status: DraftStatus::Broadcasted,
            error_message: None,
            txid: None,
            confirmation_height: None,
            created_at: "now".to_string(),
        };
        assert_eq!(spent_elsewhere_note(&d), SPENT_ELSEWHERE);
    }

    // ---------- recheck_purchase -------------------------------------------

    #[tokio::test]
    async fn a_purchase_whose_profile_is_gone_is_not_rechecked_or_sent() {
        let p = db::queries::ShakedexPurchase {
            id: "pu1".into(),
            wallet_profile_id: "gone".into(),
            name: "dexreviews".into(),
            listing_json: "{}".into(),
            lock_txid: "aa".repeat(32),
            lock_vout: 0,
            price_doos: 1_000_000,
            purchase_draft_id: "d1".into(),
            purchase_txid: "bb".repeat(32),
            destination_address: "hs1qours".into(),
            state: db::queries::PurchaseState::PendingSend,
            purchase_height: None,
            blocks_remaining: None,
            missing_since_height: None,
            rebroadcast_count: 0,
            lost_reason: None,
            finalize_draft_id: None,
            created_at: "now".into(),
            updated_at: "now".into(),
        };
        // Port 1 on loopback: a node read would fail, and none is made.
        let client = NodeRpcClient::new(
            "http://127.0.0.1:1",
            "",
            crate::noncustodial::rpc::ChainSource::LocalNode,
        );
        let err = recheck_purchase(&client, None, Some(&p), "{}")
            .await
            .unwrap_err();
        assert!(
            matches!(&err, AppError::InvalidInput(m) if m == "the purchase's wallet profile is gone; the purchase was not sent"),
            "{err:?}"
        );
    }
}
