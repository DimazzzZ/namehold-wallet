//! External read-only adapter for the HNSFans explorer.
//!
//! This adapter is strictly read-only. It is used either as a fallback in
//! `auto_fallback` mode, or as the sole source in `external_read_only` mode.
//! It normalizes explorer responses into the same shapes the frontend already
//! consumes from a local hsd (`HsdBalance`, `HsdName`, transaction rows).
//!
//! The HNSFans API surface used here is intentionally small and defensive:
//! every field is treated as optional and missing data degrades gracefully
//! rather than failing the whole read.

use reqwest::Client;
use std::time::Duration;

use crate::error::AppError;
use crate::hsd::types::{HsdBalance, HsdBid, HsdName, HsdNameStats, HsdOwner};

/// Error type for explorer requests — distinguishes transport errors (network
/// down) from HTTP errors (server returned non-2xx). This allows callers to
/// handle each case differently without fragile string matching.
#[derive(Debug, thiserror::Error)]
pub enum ExplorerError {
    /// Network-level failure (DNS, timeout, connection refused).
    #[error("Explorer transport error: {0}")]
    Transport(#[from] reqwest::Error),
    /// Server returned a non-2xx HTTP status code.
    #[error("Explorer HTTP error: {0}")]
    Http(u16),
}

impl From<ExplorerError> for AppError {
    fn from(e: ExplorerError) -> Self {
        match e {
            ExplorerError::Transport(e) => AppError::Http(e),
            ExplorerError::Http(status) => {
                AppError::Other(format!("Explorer request failed: HTTP {status}"))
            }
        }
    }
}

/// The default **mainnet** explorer API host, serving the documented
/// `/addresses`, `/names`, and `/txs` routes. This is the SOLE
/// hard-coded occurrence of the URL in the app — every construction site goes
/// through [`crate::providers::explorer_client_from_settings`], which applies
/// it only for mainnet (via [`crate::noncustodial::network::Network::default_explorer_base_url`])
/// and only when no explicit `explorer_api_url` is set (G2).
pub const DEFAULT_EXPLORER_URL: &str = "https://api.hnsfans.com";

pub struct HnsFansClient {
    http: Client,
    base_url: String,
    fallback_url: Option<String>,
}

/// The largest explorer reply read. Every request the app makes is one record
/// or a page of at most a few dozen transactions; relay policy caps a
/// transaction at 100 KB (`MAX_TX_SIZE`), so 16 MiB holds a full page of the
/// largest ones as JSON.
pub(crate) const EXPLORER_REPLY_MAX_BYTES: usize = 16 * 1024 * 1024;

/// An explorer reply's body as JSON, at most [`EXPLORER_REPLY_MAX_BYTES`] of it.
async fn read_explorer_json(resp: reqwest::Response) -> Result<serde_json::Value, AppError> {
    let body = crate::http::read_capped(resp, EXPLORER_REPLY_MAX_BYTES)
        .await
        .map_err(|e| match e {
            crate::http::BodyError::Transport(e) => AppError::Http(e),
            too_large => AppError::Other(format!("explorer {too_large}")),
        })?;
    serde_json::from_slice(&body)
        .map_err(|e| AppError::Other(format!("explorer returned invalid JSON: {e}")))
}

impl HnsFansClient {
    /// Build a client for a concrete explorer base URL. The URL must be
    /// non-empty and network-appropriate — resolution and the network gate
    /// live in [`crate::providers::explorer_client_from_settings`] (G2), so
    /// this no longer silently substitutes the mainnet default for a blank
    /// URL. A blank URL yields a client whose requests fail as transport
    /// errors, which is the correct signal when no explorer is configured.
    pub fn new(base_url: &str) -> Self {
        let base = base_url.trim_end_matches('/').to_string();
        Self {
            // shortcut: a loopback fallback behind a remote primary still goes
            // through a system proxy; it carries no secret and fails there,
            // which the failover reports. Upgrade to one client per URL if a
            // local fallback explorer becomes a real setup.
            http: crate::http::chain_source_client_builder(base_url)
                .timeout(Duration::from_secs(30))
                .build()
                .expect("failed to build HTTP client"),
            base_url: base,
            fallback_url: None,
        }
    }

    /// The explorer this client reads from.
    pub(crate) fn base_url(&self) -> &str {
        &self.base_url
    }

    /// The explorer it fails over to, if any.
    pub(crate) fn fallback_url(&self) -> Option<&str> {
        self.fallback_url.as_deref()
    }

    /// Create a client with a fallback URL for failover.
    pub fn with_fallback(base_url: &str, fallback_url: &str) -> Self {
        let mut client = Self::new(base_url);
        let trimmed = fallback_url.trim();
        if !trimmed.is_empty() {
            client.fallback_url = Some(trimmed.trim_end_matches('/').to_string());
        }
        client
    }

    /// Fetch a URL with automatic failover to the fallback explorer.
    ///
    /// Tries the primary base_url first. Failover behavior:
    /// - Transport errors (DNS, timeout, connection refused): try fallback
    /// - 4xx (client errors like 404): return the response (don't failover)
    /// - 5xx (server errors): try fallback
    ///
    /// This is the single entry point for all explorer HTTP requests — ensures
    /// every method benefits from failover when a fallback URL is configured.
    /// Low-level fetch with structural error discrimination.
    ///
    /// Returns `ExplorerError::Transport` for network failures,
    /// `ExplorerError::Http(status)` for non-2xx responses.
    /// Callers can match on the variant instead of parsing error strings.
    pub async fn get_with_fallback_explorer(
        &self,
        path: &str,
    ) -> Result<reqwest::Response, ExplorerError> {
        let primary_url = format!("{}{}", self.base_url, path);
        match self.http.get(&primary_url).send().await {
            Ok(resp) => {
                let status = resp.status();
                if status.is_success() || status.is_client_error() {
                    Ok(resp)
                } else {
                    // 5xx: try fallback
                    if let Some(ref fallback) = self.fallback_url {
                        let fallback_url = format!("{}{}", fallback, path);
                        match self.http.get(&fallback_url).send().await {
                            Ok(fb_resp) if fb_resp.status().is_success() => Ok(fb_resp),
                            Ok(fb_resp) => Err(ExplorerError::Http(fb_resp.status().as_u16())),
                            Err(e) => Err(ExplorerError::Transport(e)),
                        }
                    } else {
                        Err(ExplorerError::Http(status.as_u16()))
                    }
                }
            }
            Err(e) => {
                // Transport error; try fallback
                if let Some(ref fallback) = self.fallback_url {
                    let fallback_url = format!("{}{}", fallback, path);
                    match self.http.get(&fallback_url).send().await {
                        Ok(fb_resp) if fb_resp.status().is_success() => Ok(fb_resp),
                        Ok(fb_resp) => Err(ExplorerError::Http(fb_resp.status().as_u16())),
                        Err(fb_err) => Err(ExplorerError::Transport(fb_err)),
                    }
                } else {
                    Err(ExplorerError::Transport(e))
                }
            }
        }
    }

    /// Convenience wrapper that converts `ExplorerError` to `AppError`.
    /// All existing callers use this — no behavior change.
    pub async fn get_with_fallback(&self, path: &str) -> Result<reqwest::Response, AppError> {
        self.get_with_fallback_explorer(path)
            .await
            .map_err(Into::into)
    }

    /// Lightweight health probe. Returns Ok(()) if the explorer host is
    /// reachable.
    ///
    /// Uses structural error discrimination: transport errors (DNS, timeout)
    /// mean "unreachable" → return Err. HTTP errors (5xx) mean "reachable
    /// but unhealthy" → return Ok. This avoids fragile string matching.
    pub async fn health(&self) -> Result<(), AppError> {
        match self.get_with_fallback_explorer("/txs?limit=1").await {
            Ok(_) => Ok(()),
            Err(ExplorerError::Transport(_)) => Err(AppError::Other(
                "Explorer is unreachable (transport error)".to_string(),
            )),
            Err(ExplorerError::Http(_)) => {
                // Server returned an error status — reachable but unhealthy.
                Ok(())
            }
        }
    }

    /// Fetch the aggregate balance across a set of watch addresses.
    ///
    /// Uses the explorer's `/addresses/:address` endpoint, whose payload
    /// is `{ hash, received, spent, confirmed, unconfirmed }`.
    ///
    /// Failure handling is strict: if there are watch addresses but *every*
    /// per-address request fails (transport error or non-2xx), this returns an
    /// error rather than a misleading zero balance. A zero is only returned
    /// when the explorer genuinely reports zero for reachable addresses.
    pub async fn get_balance(&self, addresses: &[String]) -> Result<HsdBalance, AppError> {
        let mut confirmed: i64 = 0;
        let mut unconfirmed: i64 = 0;
        let mut attempted = 0usize;
        let mut succeeded = 0usize;
        let mut last_error: Option<String> = None;

        for address in addresses {
            let addr = address.trim();
            if addr.is_empty() {
                continue;
            }
            attempted += 1;
            let path = format!("/addresses/{}", addr);
            let resp = match self.get_with_fallback(&path).await {
                Ok(r) => r,
                Err(e) => {
                    last_error = Some(format!("{}: {}", addr, e));
                    continue;
                }
            };
            let body = match read_explorer_json(resp).await {
                Ok(b) => b,
                Err(e) => {
                    last_error = Some(format!("{}: {}", addr, e));
                    continue;
                }
            };
            succeeded += 1;
            confirmed += extract_amount(&body, &["confirmed", "balance", "confirmedBalance"]);
            unconfirmed += extract_amount(&body, &["unconfirmed", "unconfirmedBalance", "pending"]);
        }

        // If we had addresses to check but none succeeded, this is a provider
        // failure, not a zero balance. Surface it loudly.
        if attempted > 0 && succeeded == 0 {
            return Err(AppError::Other(format!(
                "HNSFans balance lookup failed for all {} watched address(es); last error: {}",
                attempted,
                last_error.unwrap_or_else(|| "unknown".to_string())
            )));
        }

        Ok(HsdBalance {
            confirmed,
            unconfirmed,
            locked_unconfirmed: None,
            locked_confirmed: None,
        })
    }

    /// Resolve a set of names into the standard `HsdName` shape.
    ///
    /// The `api.hnsfans.com` explorer does not expose a "names owned by address"
    /// route, so name discovery by address is not possible in external
    /// read-only mode. Instead, names are resolved from the explicit
    /// `watch_names` list (typically backed by local inventory TLDs) via the
    /// per-name `/names/:name` endpoint.
    ///
    /// The `_addresses` argument is accepted for interface compatibility but is
    /// not used: the explorer cannot enumerate names for an address.
    pub async fn get_names(
        &self,
        _addresses: &[String],
        watch_names: &[String],
    ) -> Result<Vec<HsdName>, AppError> {
        let mut names: Vec<HsdName> = Vec::new();
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();

        for watch in watch_names {
            let trimmed = watch.trim();
            if trimmed.is_empty() || seen.contains(trimmed) {
                continue;
            }
            if let Ok(name) = self.get_name_info(trimmed).await {
                if seen.insert(name.name.clone()) {
                    names.push(name);
                }
            }
        }

        Ok(names)
    }

    /// Fetch detail for a single name via `/names/:name`.
    pub async fn get_name_info(&self, name: &str) -> Result<HsdName, AppError> {
        let path = format!("/names/{}", name.trim());
        let resp = self.get_with_fallback(&path).await?;
        let body = read_explorer_json(resp).await?;
        normalize_name(&body).ok_or_else(|| {
            AppError::ExplorerFormat(format!(
                "HNSFans returned an unrecognized name payload for {} (200 OK, no `name` field)",
                name
            ))
        })
    }

    /// Like [`get_name_info`], but returns `Ok(None)` when the explorer reports
    /// the name is not found (HTTP 404 or empty/unparseable body) instead of
    /// treating it as an error.  Real transport failures (DNS, timeout, 5xx)
    /// still propagate as `Err`.
    pub async fn get_name_info_optional(&self, name: &str) -> Result<Option<HsdName>, AppError> {
        let path = format!("/names/{}", name.trim());
        let resp = self.get_with_fallback(&path).await?;
        // 404 → name unknown to the explorer (untouched / never opened).
        if resp.status().as_u16() == 404 {
            return Ok(None);
        }
        if !resp.status().is_success() {
            return Err(AppError::Other(format!(
                "HNSFans name lookup failed for {}: status {}",
                name,
                resp.status()
            )));
        }
        let body = read_explorer_json(resp).await?;
        match normalize_name(&body) {
            Some(n) => Ok(Some(n)),
            None => {
                // A recognized "genuinely no data" body (Task 11 / S1): the
                // explorer's own empty-object convention for "nothing here"
                // (mirrored by the existing `{}` contract test). Distinct
                // from a NON-empty body that just doesn't have `name` — that
                // is the explorer's shape drifting, not an empty answer, and
                // must be loud rather than silently read as "not found".
                if looks_like_empty_payload(&body) {
                    Ok(None)
                } else {
                    Err(AppError::ExplorerFormat(format!(
                        "HNSFans returned an unrecognized name payload for {} (200 OK, no `name` field): {}",
                        name, body
                    )))
                }
            }
        }
    }

    /// Fetch recent transactions touching any watch address.
    ///
    /// The `api.hnsfans.com` explorer exposes `/txs/:hash` (single tx) and
    /// `/txs?limit&offset&height` (recent global txs), but it does **not**
    /// expose a "transactions for address" route. Address-scoped transaction
    /// history is therefore not available in external read-only mode, so this
    /// returns an empty list rather than querying a non-existent endpoint.
    ///
    /// The `_addresses` argument is kept for interface compatibility.
    pub async fn get_transactions(
        &self,
        _addresses: &[String],
    ) -> Result<serde_json::Value, AppError> {
        Ok(serde_json::Value::Array(Vec::new()))
    }

    // --- Owned-name discovery (node-free) ----------------------------------
    //
    // HNSFans has no "names owned by address" route, but it DOES expose enough
    // to reconstruct ownership without a node:
    //   * `/txs?address=&limit=&offset=` — the txs an address touched.
    //   * `/txs/:hash` — single-tx detail whose outputs are flattened with
    //     `action` + `name` + `address` (the covenant info the list endpoint and
    //     the `covenant` field omit).
    //   * `/names/:name/history` — newest-first covenant history; its latest
    //     entry's (txid,index) points at the current owner output.
    // The explorer rate-limits rapid requests (HTTP 403), so callers throttle
    // and treat any error mid-crawl as "stop this pass, keep what we have".

    /// One page of the txids an address participated in, plus the total count.
    pub async fn get_address_txids(
        &self,
        address: &str,
        limit: u32,
        offset: u32,
    ) -> Result<(Vec<String>, u64), AppError> {
        let path = format!(
            "/txs?address={}&limit={}&offset={}",
            address.trim(),
            limit,
            offset
        );
        let resp = self.get_with_fallback(&path).await?;
        let body = read_explorer_json(resp).await?;
        // The recognized shape always carries a `result` array (empty when the
        // address has no txs). Its total absence on a 200 means the explorer's
        // contract drifted — loud error, not a silent "0 transactions".
        if !has_array_field(&body, "result") {
            return Err(AppError::ExplorerFormat(format!(
                "HNSFans returned an unrecognized txs payload for address {} (200 OK, no `result` array): {}",
                address, body
            )));
        }
        let total = body.get("total").and_then(|v| v.as_u64()).unwrap_or(0);
        let hashes = body
            .get("result")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|t| {
                        t.get("hash")
                            .and_then(|h| h.as_str())
                            .map(|s| s.to_string())
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        Ok((hashes, total))
    }

    /// The block hash and height the explorer names for transaction `hash`
    /// (`/txs/:hash`), or `None` when it does not know the transaction
    /// (hsd's 404) or has it in no block (`block: null`, `height: -1`). A
    /// reply with a height and no block, or without both fields, is not the
    /// explorer's: an error, never a verdict.
    pub async fn tx_block(&self, hash: &str) -> Result<Option<(String, i64)>, AppError> {
        let path = format!("/txs/{}", txid_hex(hash)?);
        let resp = self.get_with_fallback(&path).await?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !resp.status().is_success() {
            return Err(AppError::Other(format!(
                "the explorer refused {path} (status {})",
                resp.status()
            )));
        }
        let body = read_explorer_json(resp).await?;
        if body.get("hash").and_then(serde_json::Value::as_str) != Some(txid_hex(hash)?) {
            return Err(AppError::ExplorerFormat(format!(
                "HNSFans answered for another transaction than {hash}: {body}"
            )));
        }
        let height = body.get("height").and_then(serde_json::Value::as_i64);
        match (height, body.get("block")) {
            (Some(h), Some(serde_json::Value::Null)) if h < 0 => Ok(None),
            (Some(h), Some(serde_json::Value::String(b))) if h >= 0 => Ok(Some((b.clone(), h))),
            _ => Err(AppError::ExplorerFormat(format!(
                "HNSFans returned an unrecognized tx payload for {hash}: {body}"
            ))),
        }
    }

    /// The newest transactions on `address`, at most `limit`, each with its
    /// height and confirmations (-1 and 0 when the explorer has it in no
    /// block: `height` -1 or null), from `/txs?address=`. A reply without a
    /// `result` list, or an entry without a hash, is an error.
    pub async fn address_txs(
        &self,
        address: &str,
        limit: u32,
    ) -> Result<Vec<(String, i64, u64)>, AppError> {
        let path = format!("/txs?address={}&limit={limit}&offset=0", address.trim());
        let resp = self.get_with_fallback(&path).await?;
        if !resp.status().is_success() {
            return Err(AppError::Other(format!(
                "the explorer refused {path} (status {})",
                resp.status()
            )));
        }
        let body = read_explorer_json(resp).await?;
        let Some(list) = body.get("result").and_then(|r| r.as_array()) else {
            return Err(AppError::ExplorerFormat(format!(
                "HNSFans returned an unrecognized txs payload for address {address}: {body}"
            )));
        };
        list.iter()
            .map(|t| {
                let Some(hash) = t.get("hash").and_then(|h| h.as_str()) else {
                    return Err(AppError::ExplorerFormat(format!(
                        "HNSFans listed a transaction without its hash for {address}: {t}"
                    )));
                };
                // A height that is not a number (null for a transaction in
                // no block) is no height: such a transaction counts for
                // nothing here.
                let height = t
                    .get("height")
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(-1);
                let confirmations = if height < 0 {
                    0
                } else {
                    // A mined entry without its count reads as one block
                    // deep, the least a mined transaction is.
                    t.get("confirmations")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(1)
                };
                Ok((hash.to_owned(), height, confirmations))
            })
            .collect()
    }

    /// The addresses transaction `hash` pays (`/txs/:hash` `outputs[].address`);
    /// empty when the explorer does not know it. A reply without an `outputs`
    /// list is an error.
    pub async fn tx_output_addresses(&self, hash: &str) -> Result<Vec<String>, AppError> {
        let path = format!("/txs/{}", txid_hex(hash)?);
        let resp = self.get_with_fallback(&path).await?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(Vec::new());
        }
        let body = read_explorer_json(resp).await?;
        let Some(outputs) = body.get("outputs").and_then(|o| o.as_array()) else {
            return Err(AppError::ExplorerFormat(format!(
                "HNSFans returned an unrecognized tx payload for {hash}: {body}"
            )));
        };
        Ok(outputs
            .iter()
            .filter_map(|o| o.get("address").and_then(|a| a.as_str()).map(str::to_owned))
            .collect())
    }

    /// The name-bearing outputs of a single tx. Each carries the covenant
    /// `action`, the resolved `name`, the owning `address`, and its output
    /// `index` (position in the full output list).
    pub async fn get_tx_named_outputs(&self, hash: &str) -> Result<Vec<NamedOutput>, AppError> {
        let path = format!("/txs/{}", hash.trim());
        let resp = self.get_with_fallback(&path).await?;
        let body = read_explorer_json(resp).await?;
        // The recognized shape always carries an `outputs` array (empty for a
        // tx with no name-bearing outputs). Its total absence on a 200 means
        // the explorer's contract drifted — loud error, not a silent "no
        // named outputs" that makes ownership resolution falsely conclude a
        // name was transferred away.
        if !has_array_field(&body, "outputs") {
            return Err(AppError::ExplorerFormat(format!(
                "HNSFans returned an unrecognized tx payload for {} (200 OK, no `outputs` array): {}",
                hash, body
            )));
        }
        Ok(parse_named_outputs(&body))
    }

    /// The current owner outpoint `(txid, index)` of a name, from the newest
    /// entry of `/names/:name/history`. `None` if the name has no history
    /// (a recognized-but-empty `result`/bare array).
    pub async fn get_name_current_owner(
        &self,
        name: &str,
    ) -> Result<Option<(String, u32)>, AppError> {
        let path = format!("/names/{}/history", name.trim());
        let resp = self.get_with_fallback(&path).await?;
        let body = read_explorer_json(resp).await?;
        // Recognized shapes: `{ "result": [...] }` (possibly empty) or a bare
        // `[...]` array. Anything else on a 200 is a format drift — loud
        // error, not a silent "no owner history" (which would make repair
        // conclude every owned name was transferred away).
        if !history_shape_recognized(&body) {
            return Err(AppError::ExplorerFormat(format!(
                "HNSFans returned an unrecognized history payload for {} (200 OK, no `result`/array shape): {}",
                name, body
            )));
        }
        Ok(newest_owner_outpoint(&body))
    }
}

// ---------------------------------------------------------------------------
// ExplorerProvider trait (Task 11 / S1)
// ---------------------------------------------------------------------------
//
// The explorer read surface that `commands/sync.rs` and `commands/read.rs`
// actually call, extracted so a future non-HNSFans explorer could implement
// it instead of `HnsFansClient` without touching call sites.
//
// Deliberately NOT `dyn`-compatible: these are native `async fn`s in a trait
// (stable since Rust 1.75 — no `async-trait` crate needed), which the
// compiler desugars to an anonymous `impl Future` return that can't be
// boxed into a trait object without extra machinery. That's fine here —
// every call site already holds (or constructs, via
// [`crate::providers::explorer_client_from_settings`]) a *concrete* client,
// never a trait object, so a generic bound (`impl ExplorerProvider` /
// `<C: ExplorerProvider>`) gets the same swappability with zero new
// dependencies and far less churn than making this `dyn`-safe. If a second
// explorer implementation ever needs runtime (not compile-time) selection,
// revisit with `async-trait` or a hand-boxed `Pin<Box<dyn Future>>` then.
pub trait ExplorerProvider {
    /// Like a plain name lookup, but `Ok(None)` for "explorer confirms this
    /// name has no data" (404, or a recognized-empty 200 body) instead of an
    /// error — callers use this to synthesize an AVAILABLE result.
    fn get_name_info_optional(
        &self,
        name: &str,
    ) -> impl std::future::Future<Output = Result<Option<HsdName>, AppError>> + Send;

    /// The current owner outpoint `(txid, index)` of a name, or `None` if it
    /// has no recorded history.
    fn get_name_current_owner(
        &self,
        name: &str,
    ) -> impl std::future::Future<Output = Result<Option<(String, u32)>, AppError>> + Send;

    /// The name-bearing outputs of a single tx.
    fn get_tx_named_outputs(
        &self,
        hash: &str,
    ) -> impl std::future::Future<Output = Result<Vec<NamedOutput>, AppError>> + Send;

    /// One page of the txids an address participated in, plus the total count.
    fn get_address_txids(
        &self,
        address: &str,
        limit: u32,
        offset: u32,
    ) -> impl std::future::Future<Output = Result<(Vec<String>, u64), AppError>> + Send;

    /// Aggregate balance across a set of watch addresses.
    fn get_balance(
        &self,
        addresses: &[String],
    ) -> impl std::future::Future<Output = Result<HsdBalance, AppError>> + Send;
}

impl ExplorerProvider for HnsFansClient {
    async fn get_name_info_optional(&self, name: &str) -> Result<Option<HsdName>, AppError> {
        HnsFansClient::get_name_info_optional(self, name).await
    }

    async fn get_name_current_owner(&self, name: &str) -> Result<Option<(String, u32)>, AppError> {
        HnsFansClient::get_name_current_owner(self, name).await
    }

    async fn get_tx_named_outputs(&self, hash: &str) -> Result<Vec<NamedOutput>, AppError> {
        HnsFansClient::get_tx_named_outputs(self, hash).await
    }

    async fn get_address_txids(
        &self,
        address: &str,
        limit: u32,
        offset: u32,
    ) -> Result<(Vec<String>, u64), AppError> {
        HnsFansClient::get_address_txids(self, address, limit, offset).await
    }

    async fn get_balance(&self, addresses: &[String]) -> Result<HsdBalance, AppError> {
        HnsFansClient::get_balance(self, addresses).await
    }
}

// ---------------------------------------------------------------------------
// Loud-degradation helpers (Task 11 / S1)
// ---------------------------------------------------------------------------
//
// A handful of client methods above need to tell "the explorer recognizably
// says there's nothing here" apart from "the explorer's response shape
// changed and we can't tell what it means". The former is `Ok(None)`/`Ok(
// empty)`; the latter is `Err(AppError::ExplorerFormat)`. These helpers gate
// on the *wrapper* being present (even empty), not on there being any data.

/// `true` when `body` is a JSON value that legitimately carries no data — an
/// empty object `{}`, an empty array `[]`, or `null`. This is the explorer's
/// existing "nothing here" convention (see `get_name_info_optional`'s `{}`
/// contract test); anything with content beyond that boundary is unrecognized
/// shape, not a clean "no data".
fn looks_like_empty_payload(body: &serde_json::Value) -> bool {
    match body {
        serde_json::Value::Null => true,
        serde_json::Value::Object(m) => m.is_empty(),
        serde_json::Value::Array(a) => a.is_empty(),
        _ => false,
    }
}

/// `true` when `body` has `key` set to a JSON array (possibly empty) — the
/// normal, recognized wrapper shape for a list endpoint.
/// `hash` as a transaction id goes into a request path: 64 hex characters,
/// nothing else (a counterparty names the HNS lock's transaction).
fn txid_hex(hash: &str) -> Result<&str, AppError> {
    let h = hash.trim();
    if h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit()) {
        Ok(h)
    } else {
        Err(AppError::InvalidInput(format!(
            "'{h}' is not a transaction id"
        )))
    }
}

fn has_array_field(body: &serde_json::Value, key: &str) -> bool {
    body.get(key).map(|v| v.is_array()).unwrap_or(false)
}

/// `true` when `body` is a recognized `/names/:name/history` shape: a
/// `result` array (possibly empty) or a bare top-level array.
fn history_shape_recognized(body: &serde_json::Value) -> bool {
    has_array_field(body, "result") || body.is_array()
}

/// A name-bearing transaction output as flattened by `/txs/:hash`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedOutput {
    pub index: u32,
    pub action: String,
    pub name: String,
    pub address: String,
}

/// Extract name-bearing outputs from a `/txs/:hash` payload. The output
/// `index` is its position in the full `outputs` array.
fn parse_named_outputs(body: &serde_json::Value) -> Vec<NamedOutput> {
    let mut out = Vec::new();
    let Some(arr) = body.get("outputs").and_then(|v| v.as_array()) else {
        return out;
    };
    for (i, o) in arr.iter().enumerate() {
        let name = o.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let address = o.get("address").and_then(|v| v.as_str()).unwrap_or("");
        if name.is_empty() || address.is_empty() {
            continue;
        }
        out.push(NamedOutput {
            index: i as u32,
            action: o
                .get("action")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            name: name.to_string(),
            address: address.to_string(),
        });
    }
    out
}

/// The newest `(txid, index)` from a `/names/:name/history` payload, which
/// lists entries newest-first.
fn newest_owner_outpoint(body: &serde_json::Value) -> Option<(String, u32)> {
    let rows = body
        .get("result")
        .and_then(|v| v.as_array())
        .or_else(|| body.as_array())?;
    for entry in rows {
        let txid = entry.get("txid").and_then(|v| v.as_str());
        let index = entry.get("index").and_then(|v| v.as_u64());
        if let (Some(txid), Some(index)) = (txid, index) {
            return Some((txid.to_string(), index as u32));
        }
    }
    None
}

fn extract_amount(body: &serde_json::Value, keys: &[&str]) -> i64 {
    for key in keys {
        if let Some(v) = body.get(*key) {
            if let Some(n) = v.as_i64() {
                return n;
            }
            if let Some(f) = v.as_f64() {
                return f.round() as i64;
            }
        }
    }
    0
}

/// Extract an array of name entries from a variety of wrapper shapes.
///
/// Retained as a defensive helper for parsing list-style name payloads; the
/// current `api.hnsfans.com` contract resolves names individually, so this is
/// only exercised by tests today.
#[cfg_attr(not(test), allow(dead_code))]
fn extract_name_array(body: &serde_json::Value) -> Vec<serde_json::Value> {
    let arr = body
        .get("result")
        .or_else(|| body.get("names"))
        .or_else(|| body.get("data"))
        .cloned()
        .unwrap_or_else(|| body.clone());
    match arr {
        serde_json::Value::Array(items) => items,
        _ => Vec::new(),
    }
}

/// Normalize a name payload into the standard `HsdName` shape.
///
/// This handles two payload variants:
///   * the `api.hnsfans.com` explorer shape, where the name hash is in `hash`,
///     `transfer` is a numeric block height (or `0`/null when not in transfer),
///     and `revoked` is a numeric flag (`0`/`1`);
///   * the older/object-style shape, where the hash is in `nameHash`, `owner`
///     is an object/string, and renewal stats live under `stats`.
pub(crate) fn normalize_name(entry: &serde_json::Value) -> Option<HsdName> {
    let name = entry
        .get("name")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())?;

    let owner = entry.get("owner").and_then(|o| {
        let hash = o
            .get("hash")
            .and_then(|v| v.as_str())
            .or_else(|| o.as_str())
            .map(|s| s.to_string());
        hash.map(|hash| HsdOwner {
            hash,
            index: o.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
        })
    });

    let stats = entry.get("stats").map(|s| HsdNameStats {
        renewal_period_start: s.get("renewalPeriodStart").and_then(|v| v.as_u64()),
        renewal_period_end: s.get("renewalPeriodEnd").and_then(|v| v.as_u64()),
        blocks_until_expire: s.get("blocksUntilExpire").and_then(|v| v.as_i64()),
        days_until_expire: s.get("daysUntilExpire").and_then(|v| v.as_f64()),
        // Auction-phase stats — best-effort: the explorer may omit these, in
        // which case the node `getnameinfo` path is the source of truth.
        open_period_start: s.get("openPeriodStart").and_then(|v| v.as_u64()),
        open_period_end: s.get("openPeriodEnd").and_then(|v| v.as_u64()),
        bid_period_start: s.get("bidPeriodStart").and_then(|v| v.as_u64()),
        bid_period_end: s.get("bidPeriodEnd").and_then(|v| v.as_u64()),
        reveal_period_start: s.get("revealPeriodStart").and_then(|v| v.as_u64()),
        reveal_period_end: s.get("revealPeriodEnd").and_then(|v| v.as_u64()),
        blocks_until_open: s.get("blocksUntilOpen").and_then(|v| v.as_i64()),
        blocks_until_bidding: s.get("blocksUntilBidding").and_then(|v| v.as_i64()),
        blocks_until_reveal: s.get("blocksUntilReveal").and_then(|v| v.as_i64()),
        blocks_until_close: s.get("blocksUntilClose").and_then(|v| v.as_i64()),
        hours_until_open: s.get("hoursUntilOpen").and_then(|v| v.as_f64()),
        hours_until_bidding: s.get("hoursUntilBidding").and_then(|v| v.as_f64()),
        hours_until_reveal: s.get("hoursUntilReveal").and_then(|v| v.as_f64()),
        hours_until_close: s.get("hoursUntilClose").and_then(|v| v.as_f64()),
    });

    // The explorer puts the name hash in `hash`; older payloads use `nameHash`.
    let name_hash = entry
        .get("nameHash")
        .and_then(|v| v.as_str())
        .or_else(|| entry.get("hash").and_then(|v| v.as_str()))
        .map(|s| s.to_string());

    // `transfer` may be a numeric block height (explorer) or a structured
    // object (older shape). Treat 0/null as "not transferring".
    let transfer = match entry.get("transfer") {
        Some(serde_json::Value::Number(n)) => {
            if n.as_i64() == Some(0) {
                None
            } else {
                Some(serde_json::Value::Number(n.clone()))
            }
        }
        Some(serde_json::Value::Null) | None => None,
        Some(other) => Some(other.clone()),
    };

    // `revoked` may be numeric (explorer: 0/1) or boolean (older shape).
    let revoked = entry.get("revoked").and_then(|v| {
        v.as_bool()
            .or_else(|| v.as_i64().map(|n| n != 0))
            .or_else(|| v.as_u64().map(|n| n != 0))
    });

    // Per-bid detail (Task 1 / auction bids panel). Only the HNSFans explorer
    // supplies this — node `getnameinfo` has no `bids` array, so this stays
    // `None` for node-sourced entries (nothing to map). A bid entry missing
    // `txid` is still kept (see `normalize_bid`) so it counts toward totals.
    let bids = entry
        .get("bids")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(normalize_bid).collect());

    Some(HsdName {
        name,
        name_hash,
        state: entry
            .get("state")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        height: entry.get("height").and_then(|v| v.as_u64()),
        renewal: entry.get("renewal").and_then(|v| v.as_u64()),
        owner,
        value: entry.get("value").and_then(|v| v.as_u64()),
        highest: entry.get("highest").and_then(|v| v.as_u64()),
        registered: entry.get("registered").and_then(|v| v.as_bool()),
        expired: entry.get("expired").and_then(|v| v.as_bool()),
        stats,
        transfer,
        revoked,
        bids,
    })
}

/// Normalize a single entry of a name's `bids` array (HNSFans explorer only).
/// Every field is optional and defensively extracted — a bid missing `txid`
/// (not yet broadcast/indexed by the explorer) is still returned so it counts
/// toward `myBidCount`/totals; it just can't be matched to a local commitment.
fn normalize_bid(entry: &serde_json::Value) -> Option<HsdBid> {
    Some(HsdBid {
        txid: entry
            .get("txid")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        index: entry
            .get("index")
            .and_then(|v| v.as_u64())
            .map(|n| n as u32),
        lockup: entry.get("lockup").and_then(|v| v.as_u64()),
        value: entry.get("value").and_then(|v| v.as_u64()),
        revealed: entry.get("revealed").and_then(|v| v.as_bool()),
        win: entry.get("win").and_then(|v| v.as_bool()),
        reveal: entry.get("reveal").cloned().filter(|v| !v.is_null()),
        time: entry.get("time").and_then(|v| v.as_u64()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn new_normalizes_base_url() {
        // Trailing slashes are trimmed.
        let client = HnsFansClient::new("https://example.com/");
        assert_eq!(client.base_url, "https://example.com");

        // Multiple trailing slashes are all trimmed.
        let client = HnsFansClient::new("https://example.com///");
        assert_eq!(client.base_url, "https://example.com");

        // G2: empty input no longer silently substitutes the mainnet default —
        // resolution and the network gate live in `explorer_client_from_settings`.
        // A blank URL yields an empty `base_url`; requests then fail as
        // transport errors, which is the correct signal when no explorer is
        // configured for the current network.
        let client = HnsFansClient::new("");
        assert_eq!(client.base_url, "");

        // A normal URL is preserved verbatim.
        let client = HnsFansClient::new("https://my.node:1234");
        assert_eq!(client.base_url, "https://my.node:1234");
    }

    #[test]
    fn explorer_client_from_settings_defaults_when_blank_or_missing() {
        // Task 11 / S1, G2: on mainnet the shared factory falls back to the
        // default explorer URL when `explorer_api_url` is absent/blank. On
        // non-mainnet with no explicit URL, it returns None.
        use crate::noncustodial::network::Network;

        // --- mainnet: blank/missing → default URL ---
        let empty = std::collections::HashMap::new();
        let client = crate::providers::explorer_client_from_settings(&empty, Network::Main)
            .expect("mainnet with no setting should use default");
        assert_eq!(client.base_url, DEFAULT_EXPLORER_URL);

        let mut blank = std::collections::HashMap::new();
        blank.insert("explorer_api_url.main".to_string(), "   ".to_string());
        let client = crate::providers::explorer_client_from_settings(&blank, Network::Main)
            .expect("mainnet with blank setting should use default");
        assert_eq!(client.base_url, DEFAULT_EXPLORER_URL);

        // --- mainnet: explicit URL → used verbatim ---
        let mut custom = std::collections::HashMap::new();
        custom.insert(
            "explorer_api_url.main".to_string(),
            "https://my.explorer:9999/".to_string(),
        );
        let client = crate::providers::explorer_client_from_settings(&custom, Network::Main)
            .expect("mainnet with explicit URL should use it");
        assert_eq!(client.base_url, "https://my.explorer:9999");

        // --- non-mainnet: no explicit URL → None (G2) ---
        let empty2 = std::collections::HashMap::new();
        assert!(
            crate::providers::explorer_client_from_settings(&empty2, Network::Regtest).is_none(),
            "regtest with no setting should return None"
        );
        assert!(
            crate::providers::explorer_client_from_settings(&empty2, Network::Testnet).is_none(),
            "testnet with no setting should return None"
        );

        // --- non-mainnet: explicit URL → used (user knows what they're doing) ---
        let mut explicit = std::collections::HashMap::new();
        explicit.insert(
            "explorer_api_url.regtest".to_string(),
            "https://regtest.explorer:8080".to_string(),
        );
        let client = crate::providers::explorer_client_from_settings(&explicit, Network::Regtest)
            .expect("regtest with explicit URL should use it");
        assert_eq!(client.base_url, "https://regtest.explorer:8080");
    }

    #[test]
    fn extract_amount_reads_first_matching_key() {
        let body = json!({ "balance": 500, "unconfirmed": 25 });
        assert_eq!(extract_amount(&body, &["confirmed", "balance"]), 500);
        assert_eq!(extract_amount(&body, &["unconfirmed"]), 25);
    }

    #[test]
    fn extract_amount_rounds_floats_and_defaults_to_zero() {
        let body = json!({ "confirmed": 12.7 });
        assert_eq!(extract_amount(&body, &["confirmed"]), 13);
        // No matching key -> 0.
        assert_eq!(extract_amount(&body, &["missing"]), 0);
    }

    #[test]
    fn extract_name_array_handles_wrappers_and_bare_arrays() {
        let wrapped = json!({ "result": [{ "name": "a" }, { "name": "b" }] });
        assert_eq!(extract_name_array(&wrapped).len(), 2);

        let names_key = json!({ "names": [{ "name": "c" }] });
        assert_eq!(extract_name_array(&names_key).len(), 1);

        let bare = json!([{ "name": "d" }]);
        assert_eq!(extract_name_array(&bare).len(), 1);

        // Non-array, non-wrapped payloads yield an empty vec.
        let scalar = json!({ "unexpected": true });
        assert!(extract_name_array(&scalar).is_empty());
    }

    #[test]
    fn normalize_name_requires_a_name_field() {
        // Without a `name` string, normalization fails (returns None).
        assert!(normalize_name(&json!({ "state": "OWNED" })).is_none());
    }

    #[test]
    fn normalize_name_maps_core_and_owner_fields() {
        let entry = json!({
            "name": "example",
            "nameHash": "deadbeef",
            "state": "CLOSED",
            "height": 100,
            "value": 1_000_000,
            "registered": true,
            "owner": { "hash": "ownerhash", "index": 2 },
            "stats": {
                "renewalPeriodStart": 10,
                "renewalPeriodEnd": 20,
                "blocksUntilExpire": 5,
                "daysUntilExpire": 1.5
            }
        });
        let name = normalize_name(&entry).expect("should normalize");
        assert_eq!(name.name, "example");
        assert_eq!(name.name_hash.as_deref(), Some("deadbeef"));
        assert_eq!(name.state.as_deref(), Some("CLOSED"));
        assert_eq!(name.height, Some(100));
        assert_eq!(name.value, Some(1_000_000));
        assert_eq!(name.registered, Some(true));
        let owner = name.owner.expect("owner present");
        assert_eq!(owner.hash, "ownerhash");
        assert_eq!(owner.index, 2);
        let stats = name.stats.expect("stats present");
        assert_eq!(stats.renewal_period_start, Some(10));
        assert_eq!(stats.renewal_period_end, Some(20));
        assert_eq!(stats.blocks_until_expire, Some(5));
        assert_eq!(stats.days_until_expire, Some(1.5));
    }

    #[test]
    fn normalize_name_accepts_owner_hash_as_string() {
        let entry = json!({ "name": "x", "owner": "barehash" });
        let name = normalize_name(&entry).expect("should normalize");
        let owner = name.owner.expect("owner present");
        assert_eq!(owner.hash, "barehash");
        // Missing index defaults to 0.
        assert_eq!(owner.index, 0);
    }

    #[test]
    fn normalize_name_handles_explorer_shape() {
        // Mirrors the api.hnsfans.com `/names/:name` payload: the name hash
        // lives in `hash`, `transfer` is a block height, `revoked` is 0/1.
        let entry = json!({
            "name": "examplename",
            "reserved": false,
            "hash": "1111111111111111111111111111111111111111111111111111111111111111",
            "state": "CLOSED",
            "height": 5040,
            "value": 400000,
            "renewal": 329999,
            "transfer": 335606,
            "revoked": 0
        });
        let name = normalize_name(&entry).expect("should normalize explorer shape");
        assert_eq!(name.name, "examplename");
        assert_eq!(
            name.name_hash.as_deref(),
            Some("1111111111111111111111111111111111111111111111111111111111111111")
        );
        assert_eq!(name.state.as_deref(), Some("CLOSED"));
        assert_eq!(name.height, Some(5040));
        assert_eq!(name.value, Some(400000));
        assert_eq!(name.renewal, Some(329999));
        // Non-zero transfer height is preserved.
        assert_eq!(name.transfer, Some(json!(335606)));
        // `revoked: 0` normalizes to false.
        assert_eq!(name.revoked, Some(false));
        // The explorer name shape has no owner object.
        assert!(name.owner.is_none());
    }

    #[test]
    fn normalize_name_maps_auction_phase_stats() {
        // A BIDDING name carries the bid period + the countdown to reveal; the
        // new optional stats fields must be parsed (camelCase from getnameinfo).
        let entry = json!({
            "name": "cuatesttld",
            "state": "BIDDING",
            "stats": {
                "bidPeriodStart": 100,
                "bidPeriodEnd": 110,
                "blocksUntilReveal": 7,
                "hoursUntilReveal": 1.17,
            }
        });
        let name = normalize_name(&entry).expect("should normalize");
        let stats = name.stats.expect("stats present");
        assert_eq!(stats.bid_period_start, Some(100));
        assert_eq!(stats.bid_period_end, Some(110));
        assert_eq!(stats.blocks_until_reveal, Some(7));
        assert_eq!(stats.hours_until_reveal, Some(1.17));
        // Unrelated phase fields stay None.
        assert_eq!(stats.blocks_until_close, None);
        assert_eq!(stats.blocks_until_expire, None);
    }

    #[test]
    fn normalize_name_maps_all_optional_auction_stats_and_flags() {
        // Every optional stats field present (the explorer's fullest shape),
        // plus `expired` as a bool and `revoked` as an unsigned number — this
        // exercises the `.and_then(as_u64/as_i64/as_f64/as_bool)` arms and the
        // `revoked` `.or_else(|| v.as_u64()...)` fallback that the minimal
        // fixtures leave uncovered.
        let entry = json!({
            "name": "fulltld",
            "state": "OPENING",
            "expired": true,
            "revoked": 1u64,
            "stats": {
                "openPeriodStart": 10u64,
                "openPeriodEnd": 20u64,
                "revealPeriodStart": 30u64,
                "revealPeriodEnd": 40u64,
                "blocksUntilOpen": 5i64,
                "blocksUntilBidding": 6i64,
                "blocksUntilClose": 8i64,
                "hoursUntilOpen": 0.5f64,
                "hoursUntilClose": 2.5f64,
            }
        });
        let name = normalize_name(&entry).expect("should normalize");
        let stats = name.stats.expect("stats present");
        assert_eq!(stats.open_period_start, Some(10));
        assert_eq!(stats.open_period_end, Some(20));
        assert_eq!(stats.reveal_period_start, Some(30));
        assert_eq!(stats.reveal_period_end, Some(40));
        assert_eq!(stats.blocks_until_open, Some(5));
        assert_eq!(stats.blocks_until_bidding, Some(6));
        assert_eq!(stats.blocks_until_close, Some(8));
        assert_eq!(stats.hours_until_open, Some(0.5));
        assert_eq!(stats.hours_until_close, Some(2.5));
        assert_eq!(name.expired, Some(true));
        // `revoked: 1` (unsigned) normalizes to true via the u64 fallback.
        assert_eq!(name.revoked, Some(true));
    }

    #[test]
    fn normalize_name_treats_zero_transfer_as_none() {
        let entry = json!({ "name": "x", "transfer": 0, "revoked": 1 });
        let name = normalize_name(&entry).expect("should normalize");
        // A transfer height of 0 means "not transferring".
        assert!(name.transfer.is_none());
        // `revoked: 1` normalizes to true.
        assert_eq!(name.revoked, Some(true));
    }

    #[test]
    fn normalize_name_maps_bids_array() {
        // Task 1: the explorer's per-bid detail — only source of per-bid data
        // (node `getnameinfo` has none). Every field is extracted.
        let entry = json!({
            "name": "cuatesttld",
            "state": "REVEAL",
            "bids": [
                {
                    "txid": "aaaa",
                    "index": 0,
                    "lockup": 2_000_000,
                    "value": 1_000_000,
                    "revealed": true,
                    "win": false,
                    "reveal": "bbbb",
                    "time": 1234567
                }
            ]
        });
        let name = normalize_name(&entry).expect("should normalize");
        let bids = name.bids.expect("bids present");
        assert_eq!(bids.len(), 1);
        let bid = &bids[0];
        assert_eq!(bid.txid.as_deref(), Some("aaaa"));
        assert_eq!(bid.index, Some(0));
        assert_eq!(bid.lockup, Some(2_000_000));
        assert_eq!(bid.value, Some(1_000_000));
        assert_eq!(bid.revealed, Some(true));
        assert_eq!(bid.win, Some(false));
        assert_eq!(bid.reveal, Some(json!("bbbb")));
        assert_eq!(bid.time, Some(1234567));
    }

    #[test]
    fn normalize_name_without_bids_field_leaves_bids_none() {
        // A node-sourced (or older-shape) payload with no `bids` array at all
        // must leave `HsdName.bids` as `None`, not `Some(vec![])` — the
        // distinction matters for `read_name_bids`'s empty-response contract.
        let entry = json!({ "name": "x", "state": "CLOSED" });
        let name = normalize_name(&entry).expect("should normalize");
        assert!(name.bids.is_none());
    }

    #[test]
    fn normalize_bid_without_txid_is_still_kept() {
        // A bid missing `txid` (not yet indexed) must still be counted — it
        // just can't be matched to a local commitment later.
        let entry = json!({
            "name": "cuatesttld",
            "bids": [
                { "lockup": 500_000 },
                { "txid": "cccc", "lockup": 900_000 }
            ]
        });
        let name = normalize_name(&entry).expect("should normalize");
        let bids = name.bids.expect("bids present");
        assert_eq!(bids.len(), 2);
        assert!(bids[0].txid.is_none());
        assert_eq!(bids[0].lockup, Some(500_000));
        assert_eq!(bids[1].txid.as_deref(), Some("cccc"));
    }

    #[test]
    fn parse_named_outputs_keeps_only_named_with_true_index() {
        // Mirrors /txs/:hash: outputs are flattened with action+name+address;
        // plain (NONE) outputs carry no name and must be skipped, but the named
        // output keeps its true position in the full outputs array.
        let body = json!({
            "outputs": [
                { "address": "hs1qplain", "value": 1000 },
                { "action": "NONE", "address": "hs1qplain2", "value": 0 },
                { "action": "FINALIZE", "name": "examplename", "address": "hs1qowner", "value": 400000 }
            ]
        });
        let outs = parse_named_outputs(&body);
        assert_eq!(outs.len(), 1);
        assert_eq!(outs[0].index, 2);
        assert_eq!(outs[0].action, "FINALIZE");
        assert_eq!(outs[0].name, "examplename");
        assert_eq!(outs[0].address, "hs1qowner");
        // Missing outputs array -> empty.
        assert!(parse_named_outputs(&json!({})).is_empty());
    }

    #[test]
    fn newest_owner_outpoint_takes_first_history_entry() {
        // /names/:name/history is newest-first; take the first (txid,index).
        let body = json!({
            "result": [
                { "action": "Finalize", "txid": "aa", "index": 32 },
                { "action": "Transfer", "txid": "bb", "index": 0 }
            ]
        });
        assert_eq!(newest_owner_outpoint(&body), Some(("aa".to_string(), 32)));
        // Bare array form also supported.
        let bare = json!([{ "txid": "cc", "index": 1 }]);
        assert_eq!(newest_owner_outpoint(&bare), Some(("cc".to_string(), 1)));
        // Empty -> None.
        assert_eq!(newest_owner_outpoint(&json!({ "result": [] })), None);
    }

    #[test]
    fn get_balance_sums_explorer_payload() {
        // The explorer balance payload is { hash, received, spent, confirmed,
        // unconfirmed }; we read `confirmed`/`unconfirmed`.
        let body = json!({
            "hash": "hs1qexample",
            "received": 1000000,
            "spent": 0,
            "confirmed": 1000000,
            "unconfirmed": 0
        });
        assert_eq!(
            extract_amount(&body, &["confirmed", "balance", "confirmedBalance"]),
            1000000
        );
        assert_eq!(
            extract_amount(&body, &["unconfirmed", "unconfirmedBalance", "pending"]),
            0
        );
    }

    // --- Coverage: pure helper functions and error conversions ---

    #[test]
    fn explorer_error_http_converts_to_app_error_other() {
        // Covers line 34: ExplorerError::Http(status) → AppError::Other.
        let err: AppError = ExplorerError::Http(503).into();
        match err {
            AppError::Other(msg) => assert!(msg.contains("503"), "msg was: {msg}"),
            other => panic!("expected AppError::Other, got {other:?}"),
        }
    }

    #[test]
    fn looks_like_empty_payload_covers_all_branches() {
        // null / empty object / empty array → true.
        assert!(looks_like_empty_payload(&json!(null)));
        assert!(looks_like_empty_payload(&json!({})));
        assert!(looks_like_empty_payload(&json!([])));
        // Non-empty object / array → false.
        assert!(!looks_like_empty_payload(&json!({"a": 1})));
        assert!(!looks_like_empty_payload(&json!([1])));
        // Scalar (string/number/bool) → false; covers the `_ => false` arm.
        assert!(!looks_like_empty_payload(&json!("hello")));
        assert!(!looks_like_empty_payload(&json!(42)));
        assert!(!looks_like_empty_payload(&json!(true)));
    }

    #[test]
    fn has_array_field_checks_key_shape() {
        assert!(has_array_field(&json!({"list": []}), "list"));
        assert!(has_array_field(&json!({"list": [1, 2]}), "list"));
        assert!(!has_array_field(&json!({"list": "not array"}), "list"));
        assert!(!has_array_field(&json!({}), "list"));
    }

    #[test]
    fn history_shape_recognized_accepts_result_array_or_bare_array() {
        assert!(history_shape_recognized(&json!({"result": []})));
        assert!(history_shape_recognized(&json!([])));
        assert!(history_shape_recognized(&json!([{"txid": "x"}])));
        assert!(!history_shape_recognized(&json!({})));
        assert!(!history_shape_recognized(&json!({"result": "not array"})));
    }

    #[test]
    fn normalize_name_accepts_boolean_revoked() {
        // `revoked` may be numeric (0/1) — already covered — or a bare boolean.
        let entry = json!({ "name": "x", "revoked": true });
        let name = normalize_name(&entry).expect("should normalize");
        assert_eq!(name.revoked, Some(true));

        let entry = json!({ "name": "x", "revoked": false });
        let name = normalize_name(&entry).expect("should normalize");
        assert_eq!(name.revoked, Some(false));
    }

    #[test]
    fn extract_amount_handles_negative_and_rounding() {
        // Round-half-up on positive floats.
        assert_eq!(extract_amount(&json!({"c": 0.5}), &["c"]), 1);
        // Negative floats round toward zero (Rust's f64::round is half-away-from-zero).
        assert_eq!(extract_amount(&json!({"c": -1.4}), &["c"]), -1);
        assert_eq!(extract_amount(&json!({"c": -1.5}), &["c"]), -2);
        // Integer negative preserved.
        assert_eq!(extract_amount(&json!({"c": -100}), &["c"]), -100);
    }

    #[test]
    fn with_fallback_ignores_a_blank_fallback_and_trims_a_real_one() {
        let blank = HnsFansClient::with_fallback("https://a.example/", "   ");
        assert_eq!(blank.fallback_url, None);
        let real = HnsFansClient::with_fallback("https://a.example/", " https://b.example/ ");
        assert_eq!(real.fallback_url.as_deref(), Some("https://b.example"));
    }

    #[test]
    fn extract_amount_passes_over_a_key_that_is_not_a_number() {
        let body = json!({ "confirmed": "12", "balance": 7 });
        assert_eq!(extract_amount(&body, &["confirmed", "balance"]), 7);
    }

    #[test]
    fn newest_owner_outpoint_skips_an_entry_without_an_outpoint() {
        let body = json!({
            "result": [
                { "action": "Open", "txid": "aa" },
                { "action": "Bid", "index": 3 },
                { "action": "Finalize", "txid": "bb", "index": 1 }
            ]
        });
        assert_eq!(newest_owner_outpoint(&body), Some(("bb".to_string(), 1)));
        // No entry carries both halves → None.
        let none = json!({ "result": [{ "txid": "aa" }] });
        assert_eq!(newest_owner_outpoint(&none), None);
    }

    #[tokio::test]
    async fn get_name_info_optional_returns_error_on_http_failure() {
        // A 4xx status (other than 404) surfaces the "HNSFans name lookup failed"
        // AppError::Other branch in `get_name_info_optional`. 5xx never reaches
        // it: `get_with_fallback` returns before this status check; 4xx codes
        // flow through as an Ok(resp) here.
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("GET", "/names/testname")
            .with_status(403)
            .with_body("Forbidden")
            .create_async()
            .await;

        let client = HnsFansClient::new(&server.url());
        let result = client.get_name_info_optional("testname").await;
        match result {
            Err(AppError::Other(msg)) => {
                assert!(msg.contains("HNSFans name lookup failed"), "got: {msg}");
                assert!(
                    msg.contains("403"),
                    "status code should be in message: {msg}"
                );
            }
            other => panic!("expected AppError::Other, got: {other:?}"),
        }
    }

    // --- Coverage: reachable branches flagged uncovered in Phase 4 ----------

    /// `get_balance` skips empty/whitespace addresses
    /// via `continue`, so passing only empty addresses results in `attempted=0`
    /// and returns `Ok` with zero balance (not an error).
    #[tokio::test]
    async fn get_balance_skips_empty_addresses() {
        let client = HnsFansClient::new("https://api.hnsfans.com");
        let addrs = vec!["".to_string(), "   ".to_string(), "\t".to_string()];
        let result = client.get_balance(&addrs).await;
        assert!(result.is_ok(), "empty addresses should not error");
        let balance = result.unwrap();
        assert_eq!(balance.confirmed, 0);
        assert_eq!(balance.unconfirmed, 0);
    }

    /// `extract_amount` with a float value calls
    /// `as_f64()` and rounds. This is already covered by the existing
    /// `extract_amount_rounds_floats_and_defaults_to_zero` test, but we verify
    /// it here explicitly.
    #[test]
    fn extract_amount_handles_float_via_as_f64() {
        let body = json!({ "confirmed": 12.7 });
        assert_eq!(extract_amount(&body, &["confirmed"]), 13);
    }

    /// `normalize_name` handles `transfer` field
    /// that is neither a Number nor Null (e.g., a string or boolean).
    #[test]
    fn normalize_name_handles_transfer_non_number_non_null() {
        // A name entry where `transfer` is a string (unexpected shape).
        let entry = json!({
            "name": "testname",
            "hash": "abcd1234",
            "transfer": "unexpected_string",
            "revoked": false,
        });
        let result = normalize_name(&entry);
        // The function should still normalize it successfully, carrying the
        // unexpected `transfer` value through.
        assert!(
            result.is_some(),
            "should handle non-number transfer gracefully"
        );
        let name = result.unwrap();
        assert_eq!(name.name, "testname");
    }

    /// When stats fields are present but have the wrong JSON type (e.g. strings
    /// instead of numbers), the `and_then(|v| v.as_u64())` closures return None.
    /// This covers the None arms on lines 663–676 and 729.
    #[test]
    fn normalize_name_wrong_type_stats_fields_yield_none() {
        let entry = json!({
            "name": "wrongtypes",
            "expired": "not_a_bool",
            "stats": {
                "openPeriodStart": "nope",
                "openPeriodEnd": "nope",
                "revealPeriodStart": "nope",
                "revealPeriodEnd": "nope",
                "blocksUntilOpen": "nope",
                "blocksUntilBidding": "nope",
                "blocksUntilClose": "nope",
                "hoursUntilOpen": "nope",
                "hoursUntilClose": "nope",
            }
        });
        let name = normalize_name(&entry).expect("should still normalize");
        let stats = name.stats.expect("stats object present");
        // Every typed accessor returns None because the values are strings.
        assert_eq!(stats.open_period_start, None);
        assert_eq!(stats.open_period_end, None);
        assert_eq!(stats.reveal_period_start, None);
        assert_eq!(stats.reveal_period_end, None);
        assert_eq!(stats.blocks_until_open, None);
        assert_eq!(stats.blocks_until_bidding, None);
        assert_eq!(stats.blocks_until_close, None);
        assert_eq!(stats.hours_until_open, None);
        assert_eq!(stats.hours_until_close, None);
        assert_eq!(name.expired, None);
    }

    /// The `revoked` field's third fallback `.or_else(|| v.as_u64().map(…))`
    /// is only reached when `as_bool()` and `as_i64()` both return None.
    /// In serde_json, `as_i64()` fails for values > i64::MAX, so we use one.
    #[test]
    fn normalize_name_revoked_u64_overflow_hits_as_u64_fallback() {
        let big = (i64::MAX as u64) + 1; // 2^63 — too large for as_i64()
        let entry = json!({
            "name": "bigrevoke",
            "revoked": big,
        });
        let name = normalize_name(&entry).expect("should normalize");
        // big != 0, so revoked normalizes to true via the u64 fallback.
        assert_eq!(name.revoked, Some(true));
    }
}
