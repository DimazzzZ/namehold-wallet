//! What wrapped HNS trades at on other chains' DEXes, and what HNS trades at.
//!
//! For display only: no price ever changes or blocks a bridge. Prices are
//! read only for Rosen's own tokens, pinned below from Rosen's token map
//! (checked on each chain on 2026-11-30): a search by name finds unrelated
//! "HNS" tokens, and a fake one's price could lure someone into the bridge.

use std::time::Duration;

use serde::Serialize;
use serde_json::Value;

use crate::error::AppError;
use crate::noncustodial::rosen::Target;

const DEX_UNREADABLE: &str = "The DEX price could not be read";
const HNS_UNREADABLE: &str = "The HNS price could not be read";
const REPLY_MAX_BYTES: usize = 1024 * 1024;

/// The deepest pool of a wrapped HNS token.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Market {
    /// DexScreener's DEX id, e.g. `pancakeswap`.
    pub dex: String,
    pub pair_url: String,
    pub price_usd: f64,
    pub liquidity_usd: f64,
}

/// DexScreener's chain id and Rosen's token address on it, for the chains
/// DexScreener answers for (it returns nothing for Rosen's Ergo and Cardano
/// tokens).
pub fn dex_token(target: Target) -> Option<(&'static str, &'static str)> {
    match target {
        Target::Binance => Some(("bsc", "0x034ab5561e64194b583aa2d3b0a0382c7d3ebf8a")),
        Target::Ethereum => Some(("ethereum", "0x7db56cac06c840835d488c6f41300fb9115da804")),
        Target::Ergo | Target::Cardano => None,
    }
}

fn positive(v: &Value) -> Option<f64> {
    let n = match v {
        Value::String(s) => s.parse::<f64>().ok()?,
        other => other.as_f64()?,
    };
    (n.is_finite() && n > 0.0).then_some(n)
}

/// An EVM address: `0x` and 40 hex digits.
fn evm_address(s: &str) -> Option<String> {
    let hex = s.strip_prefix("0x")?;
    (hex.len() == 40 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then(|| s.to_lowercase())
}

/// Among DexScreener's pairs on `chain` whose base token is `token`, the one
/// with the most liquidity; a pair whose price, pool or address does not read
/// is skipped. The pair's link is built here from its checked address, never
/// taken from the answer, so a bad answer cannot send the user elsewhere.
pub fn best_pair(json: &Value, chain: &str, token: &str) -> Option<Market> {
    json.as_array()?
        .iter()
        .filter(|p| {
            p["baseToken"]["address"]
                .as_str()
                .is_some_and(|a| a.eq_ignore_ascii_case(token))
        })
        .filter_map(|p| {
            let pair = evm_address(p["pairAddress"].as_str()?)?;
            Some(Market {
                dex: p["dexId"].as_str()?.to_string(),
                pair_url: format!("https://dexscreener.com/{chain}/{pair}"),
                price_usd: positive(&p["priceUsd"])?,
                liquidity_usd: positive(&p["liquidity"]["usd"])?,
            })
        })
        .max_by(|a, b| a.liquidity_usd.total_cmp(&b.liquidity_usd))
}

/// HNS in US dollars from CoinGecko's simple price answer.
pub fn hns_usd(json: &Value) -> Option<f64> {
    positive(&json["handshake"]["usd"])
}

#[cfg(test)]
thread_local! {
    static TEST_BASES: std::cell::RefCell<Option<(String, String)>> =
        const { std::cell::RefCell::new(None) };
}

/// Points [`PriceClient::default_mainnet`] at test servers, on this thread.
#[cfg(test)]
pub(crate) fn set_test_bases(dex: &str, gecko: &str) {
    TEST_BASES.with(|b| *b.borrow_mut() = Some((dex.to_string(), gecko.to_string())));
}

pub struct PriceClient {
    dex_base: String,
    gecko_base: String,
    http: reqwest::Client,
}

impl PriceClient {
    pub fn new(dex_base: &str, gecko_base: &str) -> Self {
        Self {
            dex_base: dex_base.trim_end_matches('/').to_string(),
            gecko_base: gecko_base.trim_end_matches('/').to_string(),
            http: crate::http::client_builder()
                .timeout(Duration::from_secs(15))
                .build()
                .expect("failed to build HTTP client"),
        }
    }

    pub fn default_mainnet() -> Self {
        #[cfg(test)]
        if let Some((dex, gecko)) = TEST_BASES.with(|b| b.borrow().clone()) {
            return Self::new(&dex, &gecko);
        }
        Self::new("https://api.dexscreener.com", "https://api.coingecko.com")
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

    /// The deepest pool of Rosen's token on `target`; `None` when the chain
    /// has no token DexScreener answers for, or no readable pair.
    pub async fn market(&self, target: Target) -> Result<Option<Market>, AppError> {
        let Some((chain, token)) = dex_token(target) else {
            return Ok(None);
        };
        let url = format!("{}/tokens/v1/{chain}/{token}", self.dex_base);
        Ok(best_pair(
            &self.get_json(&url, DEX_UNREADABLE).await?,
            chain,
            token,
        ))
    }

    pub async fn hns_usd(&self) -> Result<f64, AppError> {
        let url = format!(
            "{}/api/v3/simple/price?ids=handshake&vs_currencies=usd",
            self.gecko_base
        );
        hns_usd(&self.get_json(&url, HNS_UNREADABLE).await?)
            .ok_or_else(|| AppError::Other(format!("{HNS_UNREADABLE}: no price in the answer")))
    }
}
