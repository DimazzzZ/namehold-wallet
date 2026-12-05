//! Bridge HNS out through Rosen: the quote, the bridge draft and its record,
//! the confirmation rows, and the bridge's status after broadcast.
//!
//! Every number comes from live reads (Rosen's route, the fee box on Ergo,
//! Rosen's recent events, the node's tip), read again by each command: a
//! quote the frontend holds is never trusted to build with. HNS locked with
//! a fee below the guards' charge stays in the lock with no refund, so every
//! read that fails refuses.

use tauri::State;

use crate::commands::draft_ctx::{self, draft_summary, load_ctx, persist_in_tx, Ctx, DraftLabel};
use crate::db::queries::{self, RosenBridgeRow, TxDraftRow};
use crate::error::AppError;
use crate::noncustodial::actions::{self, DraftPlan, PrimaryOutput};
use crate::noncustodial::network::Network;
use crate::noncustodial::node_rpc::NodeRpc;
use crate::noncustodial::rosen::{self, Target, LOCK_ADDRESS, ROSEN_BRIDGE_ACTION};
use crate::noncustodial::send;
use crate::noncustodial::tx::Covenant;
use crate::noncustodial::types::{doos_to_hns_string, TxDraftSummary, TxSummary};
use crate::providers::dex_prices::{Market, PriceClient};
use crate::providers::rosen::{self as provider, EventStatus, Quote, RosenClient};
use crate::AppState;

const ROUTE_CLOSED: &str = "Rosen does not show HNS bridging open at the address this version \
     knows; update Namehold or check Rosen.";
const MAY_CHARGE_MORE: &str = "The bridge may charge more if Rosen changes its fee before it \
     processes this. Rosen has no refund.";

/// Bridging is for mainnet recovery-phrase wallets only: Rosen bridges
/// mainnet HNS, and the Ledger app has not been checked with the bridge's
/// data outputs.
fn refuse_unbridgeable(ctx: &Ctx) -> Result<(), AppError> {
    if ctx.network != Network::Main {
        return Err(AppError::InvalidInput(
            "Rosen bridges only mainnet HNS: switch to a mainnet wallet.".into(),
        ));
    }
    if ctx.profile_kind != "mnemonic_hot" {
        return Err(AppError::InvalidInput(
            "Bridging works only from a recovery-phrase wallet for now.".into(),
        ));
    }
    Ok(())
}

fn parse_target(target: &str) -> Result<Target, AppError> {
    Target::from_api_name(target)
        .ok_or_else(|| AppError::InvalidInput(format!("Rosen does not bridge to '{target}'.")))
}

/// What bridging `amount` to `target` costs now: the route must be open at
/// the pinned lock and the node caught up. The payload declares the config in
/// force for the node's tip; the minimum covers the most the guards may
/// charge instead ([`provider::quote_for_lock`]).
async fn live_quote(node: &dyn NodeRpc, target: Target, amount: u64) -> Result<Quote, AppError> {
    let inputs = live_inputs(node).await?;
    provider::quote_for_lock(&inputs.fee_box, &inputs.events, target, inputs.tip, amount)
}

/// What every quote is computed from: the fee box, Rosen's recent events and
/// the node's tip, read once the route is open and the node caught up.
struct LiveInputs {
    fee_box: serde_json::Value,
    events: serde_json::Value,
    tip: u32,
}

async fn live_inputs(node: &dyn NodeRpc) -> Result<LiveInputs, AppError> {
    let rosen = RosenClient::default_mainnet();
    if !provider::route_open(&rosen.assets().await?) {
        return Err(AppError::InvalidInput(ROUTE_CLOSED.into()));
    }
    draft_ctx::refuse_behind_chain(node).await?;
    let tip = node.get_blockchain_info().await?.blocks;
    let tip = u32::try_from(tip)
        .map_err(|_| AppError::Rpc(format!("node reported an impossible height {tip}")))?;
    Ok(LiveInputs {
        fee_box: rosen.fee_box().await?,
        events: rosen.handshake_events().await?,
        tip,
    })
}

const FEE_CHANGED: &str =
    "Rosen's fee changed since this bridge was built. Build the bridge again.";

/// Whether the bridge recorded as `rec` may still be signed or sent under
/// `fresh`, the live quote for its target and amount. The payload in its
/// transaction is fixed, so the fees Rosen declares now must be the ones it
/// declares, and its amount must still cover the most Rosen may charge.
pub(crate) fn fees_still_hold(rec: &RosenBridgeRow, fresh: &Quote) -> Result<(), AppError> {
    let built = (
        rec.target.as_str(),
        u64::try_from(rec.amount_doos).ok(),
        u64::try_from(rec.bridge_fee_doos).ok(),
        u64::try_from(rec.network_fee_doos).ok(),
    );
    let now = (
        fresh.target.api_name(),
        Some(fresh.amount),
        Some(fresh.bridge_fee),
        Some(fresh.network_fee),
    );
    if built != now || fresh.amount < fresh.minimum {
        return Err(AppError::InvalidInput(FEE_CHANGED.into()));
    }
    Ok(())
}

/// Read Rosen's fee again for the bridge recorded as `rec`, through `node`
/// for the tip, and refuse unless [`fees_still_hold`]. Run before a bridge is
/// signed and before it is sent: a draft can wait for days, and a failed read
/// refuses too.
pub(crate) async fn recheck_bridge(
    node: &dyn NodeRpc,
    rec: &RosenBridgeRow,
) -> Result<(), AppError> {
    let target = Target::from_api_name(&rec.target)
        .ok_or_else(|| corrupted("the bridge record names no known chain"))?;
    let amount = u64::try_from(rec.amount_doos)
        .map_err(|_| corrupted("the bridge record's amount is negative"))?;
    fees_still_hold(rec, &live_quote(node, target, amount).await?)
}

fn amount_of(value_doos: i64) -> Result<u64, AppError> {
    u64::try_from(value_doos)
        .map_err(|_| AppError::InvalidInput("amount must not be negative".into()))
}

/// The fees and the amount that arrives for bridging `value_doos` to
/// `target`, from live reads. Only to show: the build reads everything again.
#[tauri::command]
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn rosen_bridge_quote(
    state: State<'_, AppState>,
    target: String,
    value_doos: i64,
) -> Result<Quote, AppError> {
    let target = parse_target(&target)?;
    let amount = amount_of(value_doos)?;
    let ctx = load_ctx(&state)?;
    refuse_unbridgeable(&ctx)?;
    live_quote(&ctx.node, target, amount).await
}

/// The chains in the order the bridge dialog lists them.
const MARKET_CHAINS: [Target; 4] = [
    Target::Ergo,
    Target::Cardano,
    Target::Ethereum,
    Target::Binance,
];

/// One chain on the bridge card: its fees at amount 0 (`None` when the fees
/// did not read, see [`RosenMarkets::fee_error`]) and where its wrapped HNS
/// trades. `tracked` is false for a chain whose price is never looked up;
/// a tracked chain with `market: None` and no `market_error` has no pair.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChainMarket {
    pub target: Target,
    pub tracked: bool,
    pub network_fee: Option<u64>,
    pub bridge_fee: Option<u64>,
    pub ratio_bp: Option<u64>,
    pub minimum: Option<u64>,
    pub market: Option<Market>,
    pub market_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RosenMarkets {
    pub chains: Vec<ChainMarket>,
    pub fee_error: Option<String>,
    pub hns_usd: Option<f64>,
    pub hns_usd_error: Option<String>,
}

/// Everything the bridge card shows, each source on its own: the fees and
/// minimums from the same live reads as a quote, and prices for display
/// only. A price never reaches a transaction.
#[tauri::command]
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn rosen_markets(state: State<'_, AppState>) -> Result<RosenMarkets, AppError> {
    let ctx = load_ctx(&state).and_then(|ctx| refuse_unbridgeable(&ctx).map(|()| ctx));
    let prices = PriceClient::default_mainnet();
    let fees = async {
        let inputs = live_inputs(&ctx?.node).await?;
        MARKET_CHAINS
            .iter()
            .map(|&t| {
                let q =
                    provider::quote_for_lock(&inputs.fee_box, &inputs.events, t, inputs.tip, 0)?;
                let cfg = provider::fee_config_from_box(
                    &inputs.fee_box,
                    t,
                    inputs.tip.saturating_add(1),
                )?;
                Ok((q, cfg.ratio_bp))
            })
            .collect::<Result<Vec<_>, AppError>>()
    };
    let markets = async {
        let mut out = Vec::new();
        for t in MARKET_CHAINS {
            out.push(prices.market(t).await);
        }
        out
    };
    let (fees, markets, hns) = tokio::join!(fees, markets, prices.hns_usd());
    let (fees, fee_error) = match fees {
        Ok(f) => (Some(f), None),
        Err(e) => (None, Some(e.to_string())),
    };
    let chains = MARKET_CHAINS
        .iter()
        .zip(markets)
        .enumerate()
        .map(|(i, (&target, market))| {
            let fee = fees.as_ref().map(|f| &f[i]);
            let (market, market_error) = match market {
                Ok(m) => (m, None),
                Err(e) => (None, Some(e.to_string())),
            };
            ChainMarket {
                target,
                tracked: crate::providers::dex_prices::dex_token(target).is_some(),
                network_fee: fee.map(|(q, _)| q.network_fee),
                bridge_fee: fee.map(|(q, _)| q.bridge_fee),
                ratio_bp: fee.map(|(_, r)| *r),
                minimum: fee.map(|(q, _)| q.minimum),
                market,
                market_error,
            }
        })
        .collect();
    let (hns_usd, hns_usd_error) = match hns {
        Ok(p) => (Some(p), None),
        Err(e) => (None, Some(e.to_string())),
    };
    Ok(RosenMarkets {
        chains,
        fee_error,
        hns_usd,
        hns_usd_error,
    })
}

/// Build (not sign) a bridge of `value_doos` to `to_address` on `target`.
#[tauri::command]
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn build_bridge_hns_draft(
    state: State<'_, AppState>,
    target: String,
    to_address: String,
    value_doos: i64,
    fee_rate: Option<u64>,
) -> Result<TxDraftSummary, AppError> {
    let target = parse_target(&target)?;
    let amount = amount_of(value_doos)?;
    let to_address = to_address.trim();
    let ctx = load_ctx(&state)?;
    refuse_unbridgeable(&ctx)?;
    // A wrong address is said before anything is read from the network.
    rosen::encode_address(target, to_address)?;
    let quote = live_quote(&ctx.node, target, amount).await?;
    let rate = draft_ctx::fee_rate(&ctx, fee_rate)?;
    let conn = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
    build_bridge_draft_inner(&conn, &ctx, &quote, to_address, rate)
}

/// The bridge draft for `quote` (read live by the caller): its data chunks,
/// then `quote.amount` to Rosen's lock, then change. Change after the lock is
/// never read as data: Rosen reads chunks only before the lock. The draft,
/// its reserved coins and its `rosen_bridges` record commit together.
pub(crate) fn build_bridge_draft_inner(
    conn: &rusqlite::Connection,
    ctx: &Ctx,
    quote: &Quote,
    to_address: &str,
    rate: u64,
) -> Result<TxDraftSummary, AppError> {
    refuse_unbridgeable(ctx)?;
    if quote.amount < quote.minimum.max(1) {
        return Err(AppError::InvalidInput(format!(
            "Rosen bridges at least {} now: a smaller amount would not cover its fees, and the \
             HNS would stay in the bridge with no refund.",
            doos_to_hns_string(quote.minimum)
        )));
    }
    let addr_bytes = rosen::encode_address(quote.target, to_address)?;
    let payload = rosen::payload(
        quote.target,
        quote.bridge_fee,
        quote.network_fee,
        &addr_bytes,
    )?;
    let none = |value, address| PrimaryOutput {
        value,
        address,
        covenant: Covenant::default(),
    };
    let mut outputs: Vec<PrimaryOutput> = rosen::chunk_outputs(ctx.network, &payload)?
        .into_iter()
        .map(|c| none(c.value, c.address))
        .collect();
    outputs.push(none(quote.amount, LOCK_ADDRESS.to_string()));
    let res = actions::build_batch_plan(
        ctx.network,
        ctx.account,
        &[],
        &outputs,
        &ctx.funding,
        &ctx.change_address,
        rate,
    )
    .map_err(|e| send::explain_waiting_coins(conn, &ctx.profile_id, e))?;
    let as_i64 =
        |v: u64| i64::try_from(v).map_err(|_| AppError::InvalidInput("amount too large".into()));
    let tx = conn.unchecked_transaction()?;
    let draft_id = persist_in_tx(
        &tx,
        &ctx.profile_id,
        &DraftLabel {
            action: ROSEN_BRIDGE_ACTION,
            name: "",
            recipient: Some(LOCK_ADDRESS),
            name_list: None,
            warnings: &[],
        },
        &res,
    )?;
    queries::insert_rosen_bridge(
        &tx,
        &RosenBridgeRow {
            draft_id: draft_id.clone(),
            wallet_profile_id: ctx.profile_id.clone(),
            target: quote.target.api_name().to_string(),
            to_address: to_address.to_string(),
            amount_doos: as_i64(quote.amount)?,
            bridge_fee_doos: as_i64(quote.bridge_fee)?,
            network_fee_doos: as_i64(quote.network_fee)?,
            txid: res.txid.clone(),
        },
    )?;
    tx.commit()?;
    draft_summary(conn, &draft_id)
}

fn corrupted(what: &str) -> AppError {
    AppError::Other(format!("corrupted draft: {what}"))
}

/// The secure window's rows for a bridge draft, from its record, after
/// checking that the record describes the transaction that is signed: the
/// plan's outputs, change aside, must be exactly the chunks the record's
/// target, fees and address encode, then the record's amount to the lock,
/// none of them carrying covenant items, and change (if any) last.
pub(crate) fn confirm_details_for_bridge(
    draft: &TxDraftRow,
    rec: &RosenBridgeRow,
) -> Result<serde_json::Value, AppError> {
    let summary: TxSummary = serde_json::from_str(&draft.summary_json)
        .map_err(|e| corrupted(&format!("unreadable summary: {e}")))?;
    let plan: DraftPlan = serde_json::from_str(&draft.signing_inputs_json)
        .map_err(|e| corrupted(&format!("unreadable plan: {e}")))?;
    let mismatch = || corrupted("the bridge record does not match its transaction");
    let txid = summary.txid.as_deref().ok_or_else(mismatch)?;
    if rec.draft_id != draft.id || rec.txid != txid {
        return Err(mismatch());
    }
    let network = Network::from_str_opt(&plan.network).ok_or_else(mismatch)?;
    let target = Target::from_api_name(&rec.target).ok_or_else(mismatch)?;
    let fee = |v: i64| u64::try_from(v).map_err(|_| mismatch());
    let (amount, bridge_fee, network_fee) = (
        fee(rec.amount_doos)?,
        fee(rec.bridge_fee_doos)?,
        fee(rec.network_fee_doos)?,
    );
    let payload = rosen::payload(
        target,
        bridge_fee,
        network_fee,
        &rosen::encode_address(target, &rec.to_address)?,
    )?;
    let chunks = rosen::chunk_outputs(network, &payload)?;
    // Change goes last: Rosen reads chunks only before the lock.
    if plan
        .change_output_index
        .is_some_and(|i| i + 1 != plan.outputs.len())
    {
        return Err(mismatch());
    }
    let paid: Vec<(u64, &str, u8, bool)> = plan
        .outputs
        .iter()
        .enumerate()
        .filter(|(i, _)| Some(*i) != plan.change_output_index)
        .map(|(_, o)| {
            let no_items = o.covenant_items_hex.is_empty();
            (o.value, o.address.as_str(), o.covenant_type, no_items)
        })
        .collect();
    let expected: Vec<(u64, &str, u8, bool)> = chunks
        .iter()
        .map(|c| (c.value, c.address.as_str(), 0, true))
        .chain(std::iter::once((amount, LOCK_ADDRESS, 0, true)))
        .collect();
    if paid != expected {
        return Err(mismatch());
    }
    let data_total: u64 = chunks.iter().map(|c| c.value).sum();
    let receive = amount.saturating_sub(bridge_fee.saturating_add(network_fee));
    let row = |label: &str, value: String| serde_json::json!({ "label": label, "value": value });
    let rows = vec![
        row("Action", "Bridge HNS".into()),
        row("To chain", target.label().into()),
        row("To address", rec.to_address.clone()),
        row("Amount locked", doos_to_hns_string(amount)),
        row("Bridge fee", doos_to_hns_string(bridge_fee)),
        row(
            &format!("Network fee on {}", target.label()),
            doos_to_hns_string(network_fee),
        ),
        row(
            "You receive ≈",
            format!("{} on {}", doos_to_hns_string(receive), target.label()),
        ),
        row(
            "Rosen data",
            format!(
                "{} × 0.001 HNS ({}, not spendable)",
                chunks.len(),
                doos_to_hns_string(data_total)
            ),
        ),
        row(
            "Handshake transaction fee",
            doos_to_hns_string(summary.fee_doos),
        ),
        row("Txid", txid.to_string()),
        row("Warning", MAY_CHARGE_MORE.into()),
    ];
    Ok(serde_json::json!({ "rows": rows }))
}

/// Rosen's event for a sent bridge draft, `None` while Rosen has not seen it.
#[tauri::command]
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn rosen_bridge_status(
    state: State<'_, AppState>,
    draft_id: String,
) -> Result<Option<EventStatus>, AppError> {
    let txid = {
        let conn = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
        queries::get_rosen_bridge(&conn, &draft_id)?
            .ok_or_else(|| AppError::NotFound(format!("bridge {draft_id}")))?
            .txid
    };
    let events = RosenClient::default_mainnet().handshake_events().await?;
    Ok(provider::event_for_tx(&events, &txid))
}
