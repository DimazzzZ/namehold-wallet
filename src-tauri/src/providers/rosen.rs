//! What Rosen Bridge charges and whether its HNS route is open.
//!
//! The fee config lives in one Ergo box (the MinFeeNFT box for the HNS
//! token), read from the Ergo explorer; the route and the bridge status come
//! from Rosen's own API. A fee read too low makes a lock that does not cover
//! the guards' charge, and its coins then sit in the lock with no refund, so
//! every read that fails refuses: there is no stored or default fallback.

use std::time::Duration;

use serde::Serialize;
use serde_json::Value;

use crate::error::AppError;
use crate::noncustodial::rosen::{Target, LOCK_ADDRESS};

/// The NFT every minimum-fee config box of Rosen holds.
pub const MIN_FEE_NFT: &str = "e2ed4d64393222db666f20e67803e9e6fbe6d64531e14ff52ddd95615b0cbf17";
/// HNS's token on Ergo; its fee box holds it next to [`MIN_FEE_NFT`].
pub const HNS_TOKEN: &str = "edaa0362f492cbb7c284a76d1bab12ff3468061e00b73db4a3f2cebc5aec77b3";
/// The address Rosen keeps its fee boxes at (58 of the 59 MinFeeNFT boxes on
/// 2026-12-05). The MinFeeNFT is not unique, so anyone holding a unit could
/// make a box with the same two tokens; only this address marks Rosen's.
pub const FEE_BOX_ADDRESS: &str = "9fk4S98kgDownWsgfSzeKf1ZhywnezXrPQPHsimspMWm1uxJHFR";

const FEE_UNREADABLE: &str = "Rosen's fee could not be read";
const STATUS_UNREADABLE: &str = "Rosen's bridge status could not be read";
/// Rosen's fee ratio is in basis points (`FEE_RATIO_DIVISOR = 10000n`).
const FEE_RATIO_DIVISOR: u128 = 10_000;
const BOX_PAGE: usize = 100;
/// The explorer listed 59 boxes on 2026-12-05; more than this many pages is
/// not a reply to trust.
const MAX_BOX_PAGES: usize = 10;
/// Handshake events read for the fee floor and the status: Rosen's largest
/// page (it refuses `limit` above 100, checked 2026-12-05).
const EVENTS_PAGE: u64 = 100;
/// The largest reply read: the 59-box page was 146 KB.
const REPLY_MAX_BYTES: usize = 4 * 1024 * 1024;

/// The fee config in force for one target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeeConfig {
    pub target: Target,
    /// The Handshake height the config starts after.
    pub start_height: u32,
    pub bridge_fee: u64,
    pub network_fee: u64,
    /// The bridge fee's share of the amount, in basis points.
    pub ratio_bp: u64,
}

/// What a bridge of `amount` costs. The payload declares `bridge_fee` and
/// `network_fee`, the config in force; `worst_*` are the most the guards may
/// charge instead (a config starting soon, or a higher fee Rosen recently
/// declared), and only raise `minimum`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Quote {
    pub target: Target,
    pub amount: u64,
    pub bridge_fee: u64,
    pub network_fee: u64,
    pub worst_bridge_fee: u64,
    pub worst_network_fee: u64,
    /// The smallest amount that covers the worst fees with a 5% margin.
    pub minimum: u64,
    /// What arrives at the declared fees.
    pub receive: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventStatus {
    pub status: String,
    pub to_chain: String,
    pub payment_tx_id: Option<String>,
    /// The event's page on Rosen's app, or its events list when the event
    /// carries no id the app can open.
    pub url: String,
}

fn fee_err(detail: impl std::fmt::Display) -> AppError {
    AppError::Other(format!("{FEE_UNREADABLE}: {detail}"))
}

/// The one box at [`FEE_BOX_ADDRESS`] that holds exactly the MinFeeNFT and
/// the HNS token, as Rosen's own reader takes it (`minimumFeeBox.ts:38-50`);
/// none or several is a refusal there too (`:86-93`).
pub fn select_fee_box(page: &Value) -> Result<Value, AppError> {
    let items = page["items"]
        .as_array()
        .ok_or_else(|| fee_err("the explorer sent no box list"))?;
    let fits = |b: &&Value| {
        if b["address"] != FEE_BOX_ADDRESS {
            return false;
        }
        let ids: Vec<&str> = b["assets"]
            .as_array()
            .map(|a| a.iter().filter_map(|t| t["tokenId"].as_str()).collect())
            .unwrap_or_default();
        ids.len() == 2 && ids.contains(&MIN_FEE_NFT) && ids.contains(&HNS_TOKEN)
    };
    let found: Vec<&Value> = items.iter().filter(fits).collect();
    match found.as_slice() {
        [one] => Ok((*one).clone()),
        _ => Err(fee_err(format!(
            "{} fee boxes hold the HNS token",
            found.len()
        ))),
    }
}

/// A register's rendered value parsed as JSON (R5–R9 render as nested lists).
fn register<T: serde::de::DeserializeOwned>(box_json: &Value, r: &str) -> Result<T, AppError> {
    let text = box_json["additionalRegisters"][r]["renderedValue"]
        .as_str()
        .ok_or_else(|| fee_err(format!("the fee box has no {r}")))?;
    serde_json::from_str(text).map_err(|e| fee_err(format!("{r} is not readable: {e}")))
}

/// R4: the chain names, each the hex of its ASCII bytes.
fn chain_names(box_json: &Value) -> Result<Vec<String>, AppError> {
    let text = box_json["additionalRegisters"]["R4"]["renderedValue"]
        .as_str()
        .ok_or_else(|| fee_err("the fee box has no R4"))?;
    text.trim_start_matches('[')
        .trim_end_matches(']')
        .split(',')
        .map(|h| {
            hex::decode(h.trim())
                .ok()
                .and_then(|b| String::from_utf8(b).ok())
                .ok_or_else(|| fee_err("R4 is not readable"))
        })
        .collect()
}

fn cell(rows: &[Vec<i64>], row: usize, col: usize, r: &str) -> Result<i64, AppError> {
    rows.get(row)
        .and_then(|cols| cols.get(col))
        .copied()
        .ok_or_else(|| fee_err(format!("{r} is shorter than R4/R5")))
}

fn non_negative(v: i64, r: &str) -> Result<u64, AppError> {
    u64::try_from(v).map_err(|_| fee_err(format!("{r} holds {v}")))
}

/// The config in force for a Handshake lock landing at `hns_height`.
///
/// Rosen's `getFee(fromChain, height, toChain)` (`minimumFeeBox.ts:127-155`)
/// walks the configs from the last one back, takes the first whose
/// `fromChain` start is strictly below `height`, and reads the fees from the
/// `toChain` column (`utils.ts:39-52`); a config without a `fromChain` start
/// on that walk is a refusal (`:136-139`). Here `fromChain` is `handshake`.
pub fn fee_config_from_box(
    box_json: &Value,
    target: Target,
    hns_height: u32,
) -> Result<FeeConfig, AppError> {
    let chains = chain_names(box_json)?;
    let col = |name: &str| {
        chains
            .iter()
            .position(|c| c == name)
            .ok_or_else(|| fee_err(format!("the fee box has no {name} column")))
    };
    let (hns, to) = (col("handshake")?, col(target.api_name())?);
    let starts: Vec<Vec<i64>> = register(box_json, "R5")?;
    let bridge: Vec<Vec<i64>> = register(box_json, "R6")?;
    let network: Vec<Vec<i64>> = register(box_json, "R7")?;
    let ratio: Vec<Vec<i64>> = register(box_json, "R9")?;

    // Rosen goes by box order; out-of-order starts would make that differ
    // from "the newest start", so such a box is refused rather than guessed.
    let hns_starts = (0..starts.len())
        .map(|i| cell(&starts, i, hns, "R5"))
        .collect::<Result<Vec<_>, _>>()?;
    let listed: Vec<i64> = hns_starts.iter().copied().filter(|&s| s != -1).collect();
    if listed.windows(2).any(|w| w[0] >= w[1]) {
        return Err(fee_err("the configs are not in start order"));
    }

    for (i, &start) in hns_starts.iter().enumerate().rev() {
        if start == -1 {
            return Err(fee_err("a config has no Handshake start"));
        }
        if start < i64::from(hns_height) {
            let bridge_fee = cell(&bridge, i, to, "R6")?;
            if bridge_fee == -1 {
                return Err(fee_err(format!(
                    "Rosen does not bridge to {} at this height",
                    target.api_name()
                )));
            }
            return Ok(FeeConfig {
                target,
                start_height: u32::try_from(start).map_err(|_| fee_err("R5 is out of range"))?,
                bridge_fee: non_negative(bridge_fee, "R6")?,
                network_fee: non_negative(cell(&network, i, to, "R7")?, "R7")?,
                ratio_bp: non_negative(cell(&ratio, i, to, "R9")?, "R9")?,
            });
        }
    }
    Err(fee_err(format!(
        "no config is in force at Handshake height {hns_height}"
    )))
}

/// How far past the next block a scheduled fee config still counts (~12 h).
pub const LOOKAHEAD_BLOCKS: u32 = 72;

/// The most a lock built at Handshake tip `tip_height` may be charged:
/// field-wise maxima of the config in force at `tip_height + 1` and every
/// config the box schedules to start within [`LOOKAHEAD_BLOCKS`] after it,
/// because the guards may process the event after a scheduled fee update.
/// It only raises the minimum: the payload declares the config in force.
pub fn worst_fee_config(
    box_json: &Value,
    target: Target,
    tip_height: u32,
) -> Result<FeeConfig, AppError> {
    let next = tip_height.saturating_add(1);
    let mut cfg = fee_config_from_box(box_json, target, next)?;
    // Walk back from the horizon: each step lands on the config before the
    // last one found, until the one in force.
    let mut height = next.saturating_add(LOOKAHEAD_BLOCKS);
    loop {
        let later = fee_config_from_box(box_json, target, height)?;
        if later.start_height <= cfg.start_height {
            return Ok(cfg);
        }
        cfg.bridge_fee = cfg.bridge_fee.max(later.bridge_fee);
        cfg.network_fee = cfg.network_fee.max(later.network_fee);
        cfg.ratio_bp = cfg.ratio_bp.max(later.ratio_bp);
        height = later.start_height;
    }
}

/// What bridging `amount` doos costs under `in_force` (declared), and the
/// most it may be charged: `worst`'s fees, the bridge fee raised to
/// `events_floor` (the highest fee Rosen has recently declared). A bridge fee
/// is the larger of the flat fee and the ratio.
pub fn quote(
    in_force: &FeeConfig,
    worst: &FeeConfig,
    events_floor: Option<u64>,
    amount: u64,
) -> Quote {
    let saturate = |v: u128| u64::try_from(v).unwrap_or(u64::MAX);
    let bridge_fee_of = |c: &FeeConfig| {
        c.bridge_fee.max(saturate(
            u128::from(amount) * u128::from(c.ratio_bp) / FEE_RATIO_DIVISOR,
        ))
    };
    let bridge_fee = bridge_fee_of(in_force);
    let network_fee = in_force.network_fee;
    let worst_bridge_fee = bridge_fee
        .max(bridge_fee_of(worst))
        .max(events_floor.unwrap_or(0));
    let worst_network_fee = network_fee.max(worst.network_fee);
    let covered = worst_bridge_fee.saturating_add(worst_network_fee);
    Quote {
        target: in_force.target,
        amount,
        bridge_fee,
        network_fee,
        worst_bridge_fee,
        worst_network_fee,
        minimum: saturate((u128::from(covered) * 105).div_ceil(100)),
        receive: amount.saturating_sub(bridge_fee.saturating_add(network_fee)),
    }
}

/// The quote for a lock built at Handshake tip `tip_height`, from the fee box
/// and Rosen's recent Handshake events.
pub fn quote_for_lock(
    box_json: &Value,
    events_json: &Value,
    target: Target,
    tip_height: u32,
    amount: u64,
) -> Result<Quote, AppError> {
    let in_force = fee_config_from_box(box_json, target, tip_height.saturating_add(1))?;
    let worst = worst_fee_config(box_json, target, tip_height)?;
    let floor = highest_declared_fee(events_json, in_force.start_height);
    Ok(quote(&in_force, &worst, floor, amount))
}

/// Whether Rosen lists native HNS with the pinned lock address.
pub fn route_open(assets_json: &Value) -> bool {
    assets_json["items"].as_array().is_some_and(|items| {
        items.iter().any(|a| {
            a["id"] == "hns"
                && a["isNative"] == true
                && a["lockedPerAddress"]
                    .as_array()
                    .is_some_and(|l| l.iter().any(|e| e["address"] == LOCK_ADDRESS))
        })
    })
}

/// The highest `bridgeFee` Rosen declared for a Handshake event at or after
/// `since_height`.
pub fn highest_declared_fee(events_json: &Value, since_height: u32) -> Option<u64> {
    events_json["items"]
        .as_array()?
        .iter()
        .filter(|e| e["fromChain"] == "handshake")
        .filter(|e| {
            e["height"]
                .as_u64()
                .is_some_and(|h| h >= u64::from(since_height))
        })
        .filter_map(|e| {
            let fee = &e["bridgeFee"];
            fee.as_u64().or_else(|| fee.as_str()?.parse().ok())
        })
        .max()
}

/// Rosen's app opens an event at `/events/<eventId>`, a 64-hex id (its API
/// refuses any other); anything else links the events list.
fn event_url(event_id: &Value) -> String {
    match event_id.as_str() {
        Some(id) if id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()) => {
            format!("https://app.rosen.tech/events/{id}")
        }
        _ => "https://app.rosen.tech/events".to_string(),
    }
}

/// The status of the Rosen event whose source transaction is `txid`.
pub fn event_for_tx(events_json: &Value, txid: &str) -> Option<EventStatus> {
    let e = events_json["items"]
        .as_array()?
        .iter()
        .find(|e| e["sourceTxId"] == txid)?;
    Some(EventStatus {
        status: e["status"].as_str()?.to_string(),
        to_chain: e["toChain"].as_str()?.to_string(),
        payment_tx_id: e["paymentTxId"].as_str().map(str::to_string),
        url: event_url(&e["eventId"]),
    })
}

#[cfg(test)]
thread_local! {
    static TEST_BASES: std::cell::RefCell<Option<(String, String)>> =
        const { std::cell::RefCell::new(None) };
}

/// Points [`RosenClient::default_mainnet`] at test servers, on this thread.
#[cfg(test)]
pub(crate) fn set_test_bases(ergo: &str, rosen: &str) {
    TEST_BASES.with(|b| *b.borrow_mut() = Some((ergo.to_string(), rosen.to_string())));
}

pub struct RosenClient {
    ergo_base: String,
    rosen_base: String,
    http: reqwest::Client,
}

impl RosenClient {
    pub fn new(ergo_base: &str, rosen_base: &str) -> Self {
        Self {
            ergo_base: ergo_base.trim_end_matches('/').to_string(),
            rosen_base: rosen_base.trim_end_matches('/').to_string(),
            http: crate::http::client_builder()
                .timeout(Duration::from_secs(30))
                .build()
                .expect("failed to build HTTP client"),
        }
    }

    pub fn default_mainnet() -> Self {
        #[cfg(test)]
        if let Some((ergo, rosen)) = TEST_BASES.with(|b| b.borrow().clone()) {
            return Self::new(&ergo, &rosen);
        }
        Self::new("https://api.ergoplatform.com", "https://app.rosen.tech")
    }

    async fn get_json(&self, url: &str, what: &str) -> Result<Value, AppError> {
        let fail = |detail: String| AppError::Other(format!("{what}: {detail}"));
        let resp = self
            .http
            .get(url)
            .send()
            .await
            .map_err(|e| fail(crate::http::describe(&e)))?;
        if !resp.status().is_success() {
            return Err(fail(format!("HTTP {}", resp.status())));
        }
        let body = crate::http::read_capped(resp, REPLY_MAX_BYTES)
            .await
            .map_err(|e| fail(e.to_string()))?;
        serde_json::from_slice(&body).map_err(|e| fail(format!("invalid JSON: {e}")))
    }

    /// The HNS fee box, read from every page of MinFeeNFT boxes: "exactly
    /// one" needs the whole list.
    pub async fn fee_box(&self) -> Result<Value, AppError> {
        let mut items: Vec<Value> = Vec::new();
        for _ in 0..MAX_BOX_PAGES {
            let url = format!(
                "{}/api/v1/boxes/unspent/byTokenId/{MIN_FEE_NFT}?offset={}&limit={BOX_PAGE}",
                self.ergo_base,
                items.len()
            );
            let page = self.get_json(&url, FEE_UNREADABLE).await?;
            let (Some(got), Some(total)) = (page["items"].as_array(), page["total"].as_u64())
            else {
                return Err(fee_err("the explorer sent no box list"));
            };
            if got.is_empty() && (items.len() as u64) < total {
                return Err(fee_err("the explorer's box list ended early"));
            }
            items.extend(got.iter().cloned());
            if items.len() as u64 >= total {
                return select_fee_box(&serde_json::json!({ "items": items }));
            }
        }
        Err(fee_err("the explorer lists too many fee boxes"))
    }

    pub async fn assets(&self) -> Result<Value, AppError> {
        let url = format!("{}/api/v1/assets?chain=handshake", self.rosen_base);
        self.get_json(&url, STATUS_UNREADABLE).await
    }

    /// The newest [`EVENTS_PAGE`] Handshake events, as `{ "items": [...] }`.
    /// Rosen lists events oldest first, so the count is read first and then
    /// the last page.
    pub async fn handshake_events(&self) -> Result<Value, AppError> {
        let page = |offset: u64, limit: u64| {
            format!(
                "{}/api/v1/events?fromChain=handshake&offset={offset}&limit={limit}",
                self.rosen_base
            )
        };
        let bad = |detail: &str| AppError::Other(format!("{STATUS_UNREADABLE}: {detail}"));
        let head = self.get_json(&page(0, 1), STATUS_UNREADABLE).await?;
        // Rosen sends the count as a string ("total":"9").
        let total = head["total"]
            .as_str()
            .and_then(|t| t.parse::<u64>().ok())
            .or_else(|| head["total"].as_u64())
            .ok_or_else(|| bad("Rosen sent no event count"))?;
        let offset = total.saturating_sub(EVENTS_PAGE);
        let last = self
            .get_json(&page(offset, EVENTS_PAGE), STATUS_UNREADABLE)
            .await?;
        let items = last["items"]
            .as_array()
            .ok_or_else(|| bad("Rosen sent no event list"))?;
        // More is fine (events added between the two reads), fewer is not.
        if (items.len() as u64) < total - offset {
            return Err(bad("Rosen's event list ended early"));
        }
        Ok(serde_json::json!({ "items": items }))
    }
}
