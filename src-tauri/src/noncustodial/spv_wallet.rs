//! Light mode's wallet source (spec 2026-12-07 light mode).
//!
//! An hsd SPV node holds no address index and no UTXO set, so the app's own
//! node reads (`/coin/address`, `/tx/address`, `getrawtransaction`) refuse.
//! What an SPV node does keep is its wallet plugin: a watch-only wallet made
//! from the profile's account xpub follows the profile's addresses through
//! BIP37 filters and stores every coin and transaction that pays or spends
//! them, each proven by a merkle path against the node's proof-of-work
//! headers. This client reads that wallet.
//!
//! Its answers are only about the wallet's own addresses. An address it does
//! not watch is an error, never an empty list: an empty list would read as
//! "no coins" and mark tracked coins spent.

use crate::noncustodial::network::Network;
use std::time::Duration;

use reqwest::Client;

use crate::error::AppError;
use crate::noncustodial::rpc::{read_node_json, refuse_unauthorized, NodeCoin};

/// hsd's default account lookahead, sent explicitly so a future default change
/// cannot shrink the window under the app's own gap limit.
pub const WATCH_LOOKAHEAD: u32 = 200;

/// What every light wallet's id starts with.
pub const WALLET_ID_PREFIX: &str = "nh-";

/// How long a light wallet's grown filter takes to reach the SPV node's
/// peers, with room to spare over hsd's 100 ms (`net/pool.js`
/// `queueFilterLoad`): a block that arrives before it is filtered without the
/// wallet's new addresses.
pub const LIGHT_FILTER_SETTLE: Duration = Duration::from_secs(1);

/// Why an RPC answer about an address does not count: another client of the
/// wallet plugin selected its own wallet meanwhile.
const ANOTHER_WALLET: &str = "the answer was about another wallet of this node";

/// The setting that records a profile's light-mode wallet was rescanned from
/// genesis, written only once hsd took the rescan.
pub fn light_rescanned_key(profile_id: &str) -> String {
    format!("light_wallet_rescanned.{profile_id}")
}

/// Whether `settings` record that hsd took the first reread of the profile's
/// light wallet ([`light_rescanned_key`]).
pub fn light_rescanned(
    settings: &std::collections::HashMap<String, String>,
    profile_id: &str,
) -> bool {
    settings
        .get(&light_rescanned_key(profile_id))
        .is_some_and(|v| v == "1")
}

/// hsd's refusal of an address the wallet already follows (`wallet/wallet.js`
/// `_importAddress`).
const ADDRESS_EXISTS: &str = "Address already exists.";

/// The longest id hsd's `isName` accepts (`lib/wallet/common.js`).
pub const HSD_WALLET_ID_MAX: usize = 40;

/// The hsd wallet id of a profile: its id under a prefix, limited to what
/// hsd's `isName` accepts: `[-._0-9A-Za-z]`, no `-`, `_` or `.` at either end,
/// 40 characters at the most. A profile id is 32 hex characters, so the prefix
/// has to be short: under `namehold-` the id was 41 long and hsd refused to
/// create the wallet ("Bad wallet ID") for every real profile.
pub fn wallet_id(profile_id: &str) -> String {
    let body: String = profile_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
        .take(HSD_WALLET_ID_MAX - WALLET_ID_PREFIX.len())
        .collect();
    let body = body.trim_matches(|c| matches!(c, '-' | '.' | '_'));
    format!("{WALLET_ID_PREFIX}{body}")
}

/// The wallet plugin's URL of an own (loopback) node: hsd serves it two ports
/// above the node's HTTP port (12037 → 12039, `protocol/networks.js`
/// `walletPort`). `None` for a node on another machine: light mode reads only
/// the app's own SPV node.
pub fn wallet_url_for_node(node_url: &str) -> Option<String> {
    let mut url = url::Url::parse(node_url.trim()).ok()?;
    if !crate::http::is_loopback_url(&url) {
        return None;
    }
    let port = url.port_or_known_default()?.checked_add(2)?;
    url.set_port(Some(port)).ok()?;
    Some(url.as_str().trim_end_matches('/').to_string())
}

/// The account key as hsd's wallet takes it on `network`. The app stores
/// every network's key under mainnet's BIP32 version bytes; hsd checks them
/// per network (`keyPrefix.xpubkey`: `rpub` on regtest, `tpub` on testnet)
/// and refuses another network's with "Network mismatch for xpubkey.".
pub fn hsd_account_key(network: Network, account_xpub: &str) -> Result<String, AppError> {
    let mut payload = crate::noncustodial::hd::base58check_decode(account_xpub)?;
    if payload.len() != 78 {
        return Err(AppError::InvalidInput(format!(
            "xpub payload must be 78 bytes, got {}",
            payload.len()
        )));
    }
    let version: u32 = match network {
        Network::Main => 0x0488_b21e,
        Network::Testnet => 0x0435_87cf,
        Network::Regtest => 0xeab4_fa05,
        Network::Simnet => 0x0420_bd3a,
    };
    payload[..4].copy_from_slice(&version.to_be_bytes());
    Ok(crate::noncustodial::hd::base58check_encode(&payload))
}

/// The light-mode wallet of one profile on its own SPV node.
#[derive(Clone)]
pub struct SpvWallet {
    http: Client,
    base: String,
    api_key: String,
    id: String,
}

impl std::fmt::Debug for SpvWallet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpvWallet")
            .field("base", &self.base)
            .field("id", &self.id)
            .field("api_key", &"<redacted>")
            .finish()
    }
}

impl SpvWallet {
    /// A client for `profile_id`'s wallet on the plugin at `wallet_url`.
    pub fn new(wallet_url: &str, api_key: &str, profile_id: &str) -> Self {
        Self {
            http: crate::http::chain_source_client_builder(wallet_url)
                .timeout(Duration::from_secs(30))
                .build()
                .expect("failed to build HTTP client"),
            base: wallet_url.trim_end_matches('/').to_string(),
            api_key: api_key.to_string(),
            id: wallet_id(profile_id),
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// GET a wallet path; `None` for hsd's 404 ("no such wallet / coin / tx").
    async fn get(&self, path: &str) -> Result<Option<serde_json::Value>, AppError> {
        let resp = self
            .http
            .get(format!("{}{}", self.base, path))
            .basic_auth("x", Some(&self.api_key))
            .send()
            .await?;
        let status = resp.status();
        refuse_unauthorized(status)?;
        if status == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let body = read_node_json(resp).await.map_err(|e| {
            AppError::Rpc(format!(
                "the light-mode wallet sent no JSON (status {status}): {e}"
            ))
        })?;
        if !status.is_success() {
            return Err(AppError::Rpc(format!(
                "the light-mode wallet refused {path} (status {status}): {body}"
            )));
        }
        Ok(Some(body))
    }

    /// Send `body` to `path`: the status and hsd's JSON reply, whatever the
    /// status. A refused API key is an error of its own.
    async fn request(
        &self,
        method: reqwest::Method,
        path: &str,
        body: serde_json::Value,
    ) -> Result<(reqwest::StatusCode, serde_json::Value), AppError> {
        let resp = self
            .http
            .request(method, format!("{}{}", self.base, path))
            .basic_auth("x", Some(&self.api_key))
            .json(&body)
            .send()
            .await?;
        let status = resp.status();
        refuse_unauthorized(status)?;
        let body = read_node_json(resp).await.map_err(|e| {
            AppError::Rpc(format!(
                "the light-mode wallet sent no JSON (status {status}): {e}"
            ))
        })?;
        Ok((status, body))
    }

    fn refused(path: &str, status: reqwest::StatusCode, body: &serde_json::Value) -> AppError {
        AppError::Rpc(format!(
            "the light-mode wallet refused {path} (status {status}): {body}"
        ))
    }

    async fn send_json(
        &self,
        method: reqwest::Method,
        path: &str,
        body: serde_json::Value,
    ) -> Result<serde_json::Value, AppError> {
        let (status, body) = self.request(method, path, body).await?;
        if !status.is_success() {
            return Err(Self::refused(path, status, &body));
        }
        Ok(body)
    }

    /// Whether the profile's wallet exists on the plugin.
    pub async fn exists(&self) -> Result<bool, AppError> {
        Ok(self.get(&format!("/wallet/{}", self.id)).await?.is_some())
    }

    /// Create the profile's watch-only wallet from its account xpub. hsd
    /// derives the same receive and change addresses the app derives
    /// (`m/44'/5353'/0'/{0,1}/i`).
    pub async fn create_watch(&self, account_xpub: &str) -> Result<(), AppError> {
        self.send_json(
            reqwest::Method::PUT,
            &format!("/wallet/{}", self.id),
            serde_json::json!({
                "watchOnly": true,
                "accountKey": account_xpub,
                "lookahead": WATCH_LOOKAHEAD,
            }),
        )
        .await?;
        Ok(())
    }

    /// The account key the wallet follows, as hsd spells it.
    pub async fn account_key(&self) -> Result<Option<String>, AppError> {
        Ok(self
            .get(&format!("/wallet/{}/account/default", self.id))
            .await?
            .and_then(|a| a["accountKey"].as_str().map(str::to_string)))
    }

    /// Rescan every wallet of the plugin from `height`. On an SPV node this
    /// resets the chain to `height` and downloads filtered blocks again, so
    /// the node is behind the tip until it is done.
    pub async fn rescan(&self, height: u32) -> Result<(), AppError> {
        self.send_json(
            reqwest::Method::POST,
            "/rescan",
            serde_json::json!({ "height": height }),
        )
        .await?;
        Ok(())
    }

    /// Follow `address` in the wallet though it is not one of its own keys
    /// (`POST /wallet/<id>/import`; hsd takes it on a watch-only wallet
    /// only). `true` when it was added now, `false` when the wallet already
    /// followed it, which hsd answers as an error ("Address already
    /// exists."). The node sends its grown filter to its peers a moment
    /// later (`net/pool.js` `queueFilterLoad`): a block that comes before
    /// that is filtered without the address.
    pub async fn watch_address(&self, address: &str) -> Result<bool, AppError> {
        let path = format!("/wallet/{}/import", self.id);
        let (status, body) = self
            .request(
                reqwest::Method::POST,
                &path,
                serde_json::json!({ "account": "default", "address": address.trim() }),
            )
            .await?;
        if status.is_success() && body.get("success") == Some(&serde_json::Value::Bool(true)) {
            return Ok(true);
        }
        if !status.is_success()
            && body.pointer("/error/message").and_then(|m| m.as_str()) == Some(ADDRESS_EXISTS)
        {
            return Ok(false);
        }
        Err(Self::refused(&path, status, &body))
    }

    /// Whether the wallet watches `address`: one of its own keys, or an
    /// address it was told to follow ([`Self::watch_address`]).
    pub async fn watches(&self, address: &str) -> Result<bool, AppError> {
        let address = address.trim();
        if self
            .get(&format!("/wallet/{}/key/{}", self.id, address))
            .await?
            .is_some()
        {
            return Ok(true);
        }
        // The key route answers 404 for an address the wallet only follows:
        // it has no key to show (`account.js` `derivePath`).
        self.follows(address).await
    }

    /// Whether the wallet has a path for `address`, asked of the plugin's
    /// RPC (`getaddressinfo`, `ismine`): hsd 8.0.0's wallet HTTP routes have
    /// none that answers for an imported address without changing the
    /// wallet. The RPC keeps one selected wallet for every client (it stays
    /// selected after the call) and keeps the earlier one when a selection
    /// fails, so the three calls go in one batch and the answer counts only
    /// if the selection took and the wallet selected afterwards is still this
    /// one. bweb runs a batch's calls one after the other without a lock, so
    /// another client's selection can land in between: that is asked once
    /// more, then an error. (A selection of another wallet and back again
    /// between the two calls is not seen.)
    async fn follows(&self, address: &str) -> Result<bool, AppError> {
        match self.follows_once(address).await {
            Err(e) if e.to_string().contains(ANOTHER_WALLET) => self.follows_once(address).await,
            r => r,
        }
    }

    async fn follows_once(&self, address: &str) -> Result<bool, AppError> {
        let reply = self
            .send_json(
                reqwest::Method::POST,
                "/",
                serde_json::json!([
                    { "method": "selectwallet", "params": [self.id] },
                    { "method": "getaddressinfo", "params": [address] },
                    { "method": "getwalletinfo", "params": [] },
                ]),
            )
            .await?;
        let no_answer = |why: String| {
            AppError::Rpc(format!(
                "the light-mode wallet could not say whether it watches {address}: {why}"
            ))
        };
        for i in 0..3 {
            let error = reply.pointer(&format!("/{i}/error"));
            if !error.is_some_and(serde_json::Value::is_null) {
                return Err(no_answer(match error {
                    Some(e) => e.to_string(),
                    None => "its reply is not hsd's".into(),
                }));
            }
        }
        if reply.pointer("/2/result/walletid").and_then(|v| v.as_str()) != Some(self.id.as_str()) {
            return Err(no_answer(ANOTHER_WALLET.into()));
        }
        reply
            .pointer("/1/result/ismine")
            .and_then(serde_json::Value::as_bool)
            .ok_or_else(|| no_answer("its reply is not hsd's".into()))
    }

    /// The height the plugin's wallets have read the chain to (`getwalletinfo`
    /// `height`: the wallet database's own, the same whichever wallet the RPC
    /// has selected). Below the node's tip while the node rereads the chain or
    /// the wallets catch up with new blocks.
    pub async fn height(&self) -> Result<i64, AppError> {
        let reply = self
            .send_json(
                reqwest::Method::POST,
                "/",
                serde_json::json!({ "method": "getwalletinfo", "params": [] }),
            )
            .await?;
        if !reply.get("error").is_some_and(serde_json::Value::is_null) {
            return Err(AppError::Rpc(format!(
                "the light-mode wallet did not say its height: {reply}"
            )));
        }
        reply
            .pointer("/result/height")
            .and_then(serde_json::Value::as_i64)
            .ok_or_else(|| {
                AppError::Rpc(format!(
                    "the light-mode wallet's height is not hsd's: {reply}"
                ))
            })
    }

    /// Every unspent coin of the wallet, mempool ones included.
    pub async fn coins(&self) -> Result<Vec<NodeCoin>, AppError> {
        let body = self
            .get(&format!("/wallet/{}/coin", self.id))
            .await?
            .ok_or_else(|| AppError::Rpc(self.missing()))?;
        serde_json::from_value(body).map_err(|e| {
            AppError::Rpc(format!(
                "the light-mode wallet's coin list is not hsd's: {e}"
            ))
        })
    }

    /// The unspent coins paying `address`. Refuses an address the wallet does
    /// not watch: it would answer an empty list about coins it cannot see.
    pub async fn coins_of_address(&self, address: &str) -> Result<Vec<NodeCoin>, AppError> {
        if !self.watches(address).await? {
            return Err(AppError::Rpc(format!(
                "the light-mode wallet does not watch {address}; its coins are not known here"
            )));
        }
        Ok(self
            .coins()
            .await?
            .into_iter()
            .filter(|c| c.address.as_deref() == Some(address.trim()))
            .collect())
    }

    /// One coin of the wallet; `None` when the wallet holds no such unspent
    /// coin (spent by the wallet, or never the wallet's).
    pub async fn coin(&self, txid: &str, index: u32) -> Result<Option<NodeCoin>, AppError> {
        match self
            .get(&format!("/wallet/{}/coin/{}/{}", self.id, txid, index))
            .await?
        {
            None => Ok(None),
            Some(body) => serde_json::from_value(body).map(Some).map_err(|e| {
                AppError::Rpc(format!("the light-mode wallet's coin is not hsd's: {e}"))
            }),
        }
    }

    /// A wallet transaction in the shape of hsd's verbose `getrawtransaction`
    /// as far as the app reads it (`txid`, `hash`, `hex`, `confirmations`,
    /// `blockhash`, `height`); `None` when the wallet never saw it.
    pub async fn raw_transaction(&self, txid: &str) -> Result<Option<serde_json::Value>, AppError> {
        let Some(d) = self
            .get(&format!("/wallet/{}/tx/{}", self.id, txid))
            .await?
        else {
            return Ok(None);
        };
        let hash = d.get("hash").cloned().unwrap_or(serde_json::Value::Null);
        Ok(Some(serde_json::json!({
            "txid": hash,
            "hash": hash,
            "hex": d.get("tx").cloned().unwrap_or(serde_json::Value::Null),
            "confirmations": d.get("confirmations").cloned().unwrap_or(serde_json::Value::Null),
            "blockhash": d.get("block").cloned().unwrap_or(serde_json::Value::Null),
            "height": d.get("height").cloned().unwrap_or(serde_json::Value::Null),
            "time": d.get("time").cloned().unwrap_or(serde_json::Value::Null),
        })))
    }

    /// The wallet's whole transaction history (hsd wallet "details"
    /// records), oldest first. hsd serves a page a request (`max-history-txs`,
    /// 100 unless the node was started with another) and the next one after
    /// the last hash of a page. A page can be shorter than the node's page
    /// size before the end (`txdb.js` `toDetails` skips a record it cannot
    /// read), so only an empty page ends the history. A reply that is not a
    /// list is an error on every page: a page read as empty would cut the
    /// history short and hide the newest transactions.
    ///
    /// The pages are not one snapshot: a transaction a reorg or a rescan
    /// returns to the unconfirmed tail between two requests can be skipped
    /// by the next page. A read that misses something is no verdict (light
    /// mode R5); the next read finds it.
    pub async fn history(&self) -> Result<Vec<serde_json::Value>, AppError> {
        let base = format!("/wallet/{}/tx/history", self.id);
        let mut all: Vec<serde_json::Value> = Vec::new();
        loop {
            let path = match all.last() {
                None => base.clone(),
                Some(last) => {
                    let Some(after) = last.get("hash").and_then(|h| h.as_str()) else {
                        return Err(AppError::Rpc(
                            "the light-mode wallet's history has a transaction without a hash"
                                .into(),
                        ));
                    };
                    format!("{base}?after={after}")
                }
            };
            let body = self
                .get(&path)
                .await?
                .ok_or_else(|| AppError::Rpc(self.missing()))?;
            let serde_json::Value::Array(page) = body else {
                return Err(AppError::Rpc(format!(
                    "the light-mode wallet's history is not a list: {body}"
                )));
            };
            if page.is_empty() {
                return Ok(all);
            }
            all.extend(page);
        }
    }

    fn missing(&self) -> String {
        format!(
            "the light-mode wallet {} does not exist on this node yet: Sync creates it",
            self.id
        )
    }
}

/// A wallet "details" record in the shape of hsd's `GET /tx/address` entries,
/// as far as the app reads them: `hash`, `height`, `time`, `mtime`, `block`,
/// `confirmations`, `inputs[].coin { address, value }` and `outputs[]`
/// (`value`, `address`, `covenant`). An input the wallet cannot price (not one
/// of its coins) gets `coin: null`, as hsd gives a coinbase input.
pub fn details_as_node_tx(d: &serde_json::Value) -> serde_json::Value {
    let inputs: Vec<serde_json::Value> = d
        .get("inputs")
        .and_then(|v| v.as_array())
        .map(|ins| {
            ins.iter()
                .map(|i| match i.get("address").and_then(|a| a.as_str()) {
                    Some(addr) => serde_json::json!({
                        "coin": { "address": addr, "value": i.get("value").cloned().unwrap_or(0.into()) }
                    }),
                    None => serde_json::json!({ "coin": null }),
                })
                .collect()
        })
        .unwrap_or_default();
    let pick = |k: &str| d.get(k).cloned().unwrap_or(serde_json::Value::Null);
    serde_json::json!({
        "hash": pick("hash"),
        "height": pick("height"),
        "time": pick("time"),
        "mtime": pick("mtime"),
        "block": pick("block"),
        "confirmations": pick("confirmations"),
        "fee": pick("fee"),
        "hex": pick("tx"),
        "inputs": inputs,
        "outputs": d.get("outputs").cloned().unwrap_or(serde_json::json!([])),
    })
}

impl SpvWallet {
    /// One wallet transaction in [`details_as_node_tx`]'s shape; `None` when
    /// the wallet never saw it.
    pub async fn tx_as_node(&self, txid: &str) -> Result<Option<serde_json::Value>, AppError> {
        Ok(self
            .get(&format!("/wallet/{}/tx/{}", self.id, txid))
            .await?
            .map(|d| details_as_node_tx(&d)))
    }

    /// The wallet's transactions that pay or spend `address`, newest last as
    /// hsd lists them, in [`details_as_node_tx`]'s shape. Refuses an address
    /// the wallet does not watch.
    pub async fn txs_of_address(&self, address: &str) -> Result<Vec<serde_json::Value>, AppError> {
        let address = address.trim();
        if !self.watches(address).await? {
            return Err(AppError::Rpc(format!(
                "the light-mode wallet does not watch {address}; its history is not known here"
            )));
        }
        let touches = |d: &serde_json::Value| {
            ["inputs", "outputs"].iter().any(|k| {
                d.get(*k).and_then(|v| v.as_array()).is_some_and(|xs| {
                    xs.iter()
                        .any(|x| x.get("address").and_then(|a| a.as_str()) == Some(address))
                })
            })
        };
        Ok(self
            .history()
            .await?
            .iter()
            .filter(|d| touches(d))
            .map(details_as_node_tx)
            .collect())
    }
}
