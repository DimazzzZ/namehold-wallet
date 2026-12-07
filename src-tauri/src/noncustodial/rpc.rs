//! Node-only JSON-RPC client for the non-custodial signing engine.
//!
//! This client talks ONLY to the hsd **node** API (default port 12037 mainnet),
//! never the wallet API. The non-custodial engine holds its own keys and signs
//! locally; it uses the node purely to read chain state and broadcast already
//! -signed raw transactions.
//!
//! Verified against hsd:
//!   - Node RPC is `POST /` with body `{"method": "...", "params": [...]}` and
//!     HTTP Basic auth `x:<api-key>` (lib/node/http.js, bweb RPC mount).
//!   - Default node ports: 12037 main / 13037 testnet / 14037 regtest
//!     (lib/protocol/networks.js `ports.rpc`), matching skill reference.
//!   - JSON-RPC envelope: `{ "result": <value>, "error": <null|{message,code}>,
//!     "id": <n> }` (bcurl / brpc convention used by hsd).
//!   - `sendrawtransaction` takes a hex-encoded raw tx and returns the txid hex.
//!   - `getnameinfo` / `getnameresource` take `["name"]`.
//!   - address coins are fetched over REST (`GET /coin/address/:addr`), NOT
//!     JSON-RPC — hsd has no node `getcoinsbyaddress`. Requires the node's
//!     address index (`--index-address`); callers handle the empty/err case.

use reqwest::Client;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::Duration;

use crate::error::AppError;
use crate::noncustodial::network::Network;

/// Where the engine reads chain state and broadcasts transactions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChainSource {
    /// A managed/local hsd node we control.
    LocalNode,
    /// A user-provided remote hsd node RPC endpoint.
    RemoteNode,
    /// A read-only block explorer. Broadcast is disabled in this mode.
    Explorer,
    /// An SPV (headers-only) node. Read-only in Namehold: no
    /// `--index-address` means no UTXO tracking, so `can_broadcast()` is
    /// false and reads come from the explorer.
    SpvNode,
}

impl ChainSource {
    /// Parse a bare `chain_source` value. Test-only: production code must use
    /// [`ChainSource::from_settings`], which also consults `node_mode` — this
    /// single-setting form would classify an SPV node as `LocalNode` and thus
    /// broadcast-capable.
    #[cfg(test)]
    pub fn from_setting(value: &str) -> Self {
        match value {
            "remote_node" => ChainSource::RemoteNode,
            "explorer" => ChainSource::Explorer,
            // Default/fallback is the safest local option.
            _ => ChainSource::LocalNode,
        }
    }

    /// Build the chain source considering both `chain_source` and `node_mode` settings.
    ///
    /// This is the read side of the mapping `fromConnectionMode` in
    /// `src/lib/connectionMode.ts` writes: the frontend flattens the four UI
    /// `ConnectionMode`s (`local_full` / `local_spv` / `remote_node` /
    /// `explorer`) into the persisted `(chain_source, node_mode)` pair, and
    /// this match reads that pair back as a `ChainSource`. It is not that
    /// function's inverse — the TS-side inverse is `toConnectionMode`, and
    /// this one is lossy: both `("local_node", "spv")` and
    /// `("remote_node", "spv")` collapse to `SpvNode`.
    ///
    /// Each of the four `ConnectionMode`s has a matching arm below, but the
    /// arms are deliberately wider than what the frontend writes:
    /// `("remote_node", "spv")` is unreachable via `fromConnectionMode` (it
    /// always pairs `remote_node` with `node_mode: "full"`) and exists only to
    /// stay read-only if a stale `node_mode: "spv"` survives a mode switch.
    ///
    /// Keep the two sides in lockstep — adding a UI mode requires editing
    /// both, since there is no shared source across the TS/Rust boundary.
    pub fn from_settings(settings: &std::collections::HashMap<String, String>) -> Self {
        let chain_source = settings
            .get("chain_source")
            .map(|s| s.as_str())
            .unwrap_or("local_node");
        let node_mode = settings
            .get("node_mode")
            .map(|s| s.as_str())
            .unwrap_or("full");
        match (chain_source, node_mode) {
            ("remote_node", "spv") => ChainSource::SpvNode,
            ("remote_node", _) => ChainSource::RemoteNode,
            ("explorer", _) => ChainSource::Explorer,
            (_, "spv") => ChainSource::SpvNode,
            _ => ChainSource::LocalNode,
        }
    }

    /// Whether this source can broadcast transactions via node RPC.
    pub fn can_broadcast(self) -> bool {
        matches!(self, ChainSource::LocalNode | ChainSource::RemoteNode)
    }
}

/// Node operating mode — determines sync behavior and data sources.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeMode {
    /// Full node with --index-address --index-tx (current behavior).
    Full,
    /// SPV node with --spv (faster sync, explorer-dependent).
    Spv,
}

impl NodeMode {
    pub fn from_setting(value: &str) -> Self {
        match value {
            "spv" => NodeMode::Spv,
            _ => NodeMode::Full,
        }
    }

    pub fn is_spv(self) -> bool {
        matches!(self, NodeMode::Spv)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            NodeMode::Full => "full",
            NodeMode::Spv => "spv",
        }
    }
}

/// Whether `url` is a loopback node URL on some network's default hsd RPC port
/// (12037 / 13037 / 14037 / 15037): a leftover default, not a choice. A
/// `local_node` profile without its own URL then reaches its own network's
/// port instead (spec 2026-10-24 R1). Another host, or a port no network uses
/// by default, is the user's choice and is `false`.
pub fn is_default_loopback_rpc_url(url: &str) -> bool {
    let Some(rest) = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
    else {
        return false;
    };
    let Some(authority) = rest.split(['/', '?', '#']).next() else {
        return false;
    };
    let Some((host, port)) = authority.rsplit_once(':') else {
        return false;
    };
    let Ok(port) = port.parse::<u16>() else {
        return false;
    };
    matches!(host, "127.0.0.1" | "localhost" | "[::1]")
        && Network::ALL.iter().any(|n| n.default_rpc_port() == port)
}

/// Resolve node_mode from settings map.
pub fn resolve_node_mode(settings: &std::collections::HashMap<String, String>) -> NodeMode {
    NodeMode::from_setting(
        settings
            .get("node_mode")
            .map(|s| s.as_str())
            .unwrap_or("full"),
    )
}

/// The local node mode of `network` (spec 2026-10-24 R10): every wallet of a
/// network shares its one local node, so full or SPV is the network's choice,
/// stored as `node_mode.<network>`. A network never set falls back to the
/// app-wide `node_mode`, then to full. `None` (no profile to name a network)
/// reads the app-wide value.
pub fn resolve_node_mode_for(
    settings: &std::collections::HashMap<String, String>,
    network: Option<Network>,
) -> NodeMode {
    network
        .and_then(|n| settings.get(&format!("node_mode.{}", n.as_str())))
        .map(|v| NodeMode::from_setting(v))
        .unwrap_or_else(|| resolve_node_mode(settings))
}

/// Whether `network`'s local node starts on its own (spec 2026-10-24 R10):
/// `autostart_hsd.<network>`, else the app-wide `autostart_hsd`. Only an
/// explicit "false" turns it off, as the app-wide setting always read.
pub fn autostart_hsd_for(
    settings: &std::collections::HashMap<String, String>,
    network: Network,
) -> bool {
    settings
        .get(&format!("autostart_hsd.{}", network.as_str()))
        .or_else(|| settings.get("autostart_hsd"))
        .map(String::as_str)
        != Some("false")
}

/// A node-only JSON-RPC client.
#[derive(Clone)]
pub struct NodeRpcClient {
    http: Client,
    node_url: String,
    api_key: String,
    source: ChainSource,
    /// Light mode (spec 2026-12-07): the profile's watch-only wallet on the
    /// app's own SPV node. Set only by [`NodeRpcClient::for_profile`] for an
    /// SPV source on this machine; reads of the profile's coins and
    /// transactions go to it instead of index routes the SPV node refuses.
    spv_wallet: Option<crate::noncustodial::spv_wallet::SpvWallet>,
}

// Manual `Debug` that redacts `api_key` — the key is a bearer credential for
// the node RPC and must never appear in logs or debug output (including when a
// `Ctx` holding this client is debug-printed).
impl std::fmt::Debug for NodeRpcClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NodeRpcClient")
            .field("node_url", &self.node_url)
            .field("api_key", &"<redacted>")
            .field("source", &self.source)
            .finish()
    }
}

/// The JSON-RPC envelope returned by hsd's node RPC.
#[derive(Debug, Deserialize)]
struct RpcEnvelope<T> {
    result: Option<T>,
    error: Option<RpcError>,
}

#[derive(Debug, Deserialize)]
struct RpcError {
    message: String,
    #[serde(default)]
    code: Option<i64>,
}

#[derive(Debug, Serialize)]
struct RpcRequest<'a> {
    method: &'a str,
    params: serde_json::Value,
}

/// Resolve the api-key to authenticate the node RPC with: the explicit
/// `node_rpc_api_key` setting when set, otherwise the `api-key` from the data
/// directory's `hsd.conf` (so the app talks to a node configured via hsd.conf
/// without the user re-entering the key). Empty when neither is present (a node
/// with no api-key needs none).
pub fn resolve_node_api_key(settings: &HashMap<String, String>) -> String {
    let explicit = settings
        .get("node_rpc_api_key")
        .map(|s| s.trim())
        .unwrap_or("");
    if !explicit.is_empty() {
        return explicit.to_string();
    }
    // Only consult hsd.conf when a data dir is explicitly configured, so a bare
    // settings map never touches the filesystem (and stays deterministic).
    let prefix = settings.get("hsd_prefix").map(|s| s.trim()).unwrap_or("");
    if prefix.is_empty() {
        return String::new();
    }
    read_hsd_conf_api_key(prefix).unwrap_or_default()
}

/// The setting that holds the api-key Namehold generated for the hsd it starts
/// itself on `network` (`commands::node::start_hsd`), used when no key is
/// configured: the app never starts a node that answers without one. One key
/// per network, so a regtest node never learns the mainnet node's key.
pub const fn managed_node_api_key_setting(network: Network) -> &'static str {
    match network {
        Network::Main => "managed_node_api_key.main",
        Network::Testnet => "managed_node_api_key.testnet",
        Network::Regtest => "managed_node_api_key.regtest",
        Network::Simnet => "managed_node_api_key.simnet",
    }
}

/// The api-key to authenticate to `url` with: [`resolve_node_api_key`] (the
/// configured key, then hsd.conf), else the key Namehold generated for its own
/// node ([`managed_node_api_key_for_url`]). Empty when none applies.
pub fn resolve_node_api_key_for_url(settings: &HashMap<String, String>, url: &str) -> String {
    let configured = resolve_node_api_key(settings);
    if !configured.is_empty() {
        return configured;
    }
    managed_node_api_key_for_url(settings, url)
}

/// The network whose own node listens at `url`: plain http to `127.0.0.1` or
/// `localhost` (which the client pins to `127.0.0.1`) on that network's default
/// RPC port. hsd binds `127.0.0.1`, so `[::1]` on that port is somebody else's.
fn managed_node_network_of_url(url: &str) -> Option<Network> {
    let url = url::Url::parse(url.trim()).ok()?;
    let ours = url.scheme() == "http"
        && match url.host()? {
            url::Host::Domain(d) => d.eq_ignore_ascii_case("localhost"),
            url::Host::Ipv4(a) => a == std::net::Ipv4Addr::LOCALHOST,
            url::Host::Ipv6(_) => false,
        };
    let port = url.port()?;
    Network::ALL
        .into_iter()
        .find(|n| ours && n.default_rpc_port() == port)
}

/// The key Namehold generated for `url`'s network, when `url` is that network's
/// node address AND the app's own node of that network is running: its pid
/// record names a live process with the recorded start time
/// ([`crate::commands::local_node::own_node_pid`]), which holds for this
/// session's child and for the node an earlier session left, in the app and the
/// daemon alike. Otherwise empty: whatever else answers on that port (a node of
/// the user's being adopted, a process that took the port first) never receives
/// the key, and a stored key is no reason to send it.
pub fn managed_node_api_key_for_url(settings: &HashMap<String, String>, url: &str) -> String {
    let Some(network) = managed_node_network_of_url(url) else {
        return String::new();
    };
    let key = settings
        .get(managed_node_api_key_setting(network))
        .map(|k| k.trim().to_string())
        .unwrap_or_default();
    if key.is_empty() {
        return key;
    }
    let base = crate::commands::local_node::configured_base(settings);
    let data_dir = crate::commands::local_node::network_scoped_data_dir(&base, network);
    if crate::commands::local_node::own_node_pid(std::path::Path::new(&data_dir)).is_none() {
        return String::new();
    }
    key
}

/// Words [`NodeRpcClient`]'s JSON-RPC call puts in the messages of the
/// failures that are not an answer from hsd: a body that is not JSON (e.g. a proxy's 502
/// page), a body that is not a JSON-RPC envelope, an error object hsd did not
/// send (another status, or no code), and an envelope without a result.
const NON_JSON_BODY: &str = "node returned non-JSON body";
const MALFORMED_ENVELOPE: &str = "malformed RPC envelope";
const NO_RESULT: &str = "returned no result";
const NOT_JSON_RPC_ANSWER: &str = "node reply is not hsd's JSON-RPC answer";

/// Whether `e` is hsd's own JSON-RPC error result — the node read the request
/// and refused it — rather than a transport failure or a response that never
/// came from hsd. Only a rejection proves a broadcast will not be accepted;
/// anything else may succeed on a retry.
pub fn is_node_rejection(e: &AppError) -> bool {
    matches!(e, AppError::NodeRefused { .. })
}

/// Whether `e` is hsd's own answer that it has never seen a transaction:
/// `getrawtransaction`'s `RPCError(errs.MISC_ERROR, 'Transaction not found.')`
/// (hsd 8.0.0 `lib/node/rpc.js`, `MISC_ERROR` = -1). Any other error hsd sends
/// — a parameter it refused, a method it lacks — is still its answer
/// ([`is_node_rejection`]) but says nothing about the transaction.
/// Light mode: the wallet has not seen a transaction (spec 2026-12-07 R5).
pub const LIGHT_TX_UNSEEN: &str = "light mode: the wallet has not seen this transaction in a block yet; an SPV node learns its own sends only once they are mined";

/// Light mode: the wallet holds no such unspent coin (spec 2026-12-07 R5).
pub const LIGHT_COIN_UNKNOWN: &str = "light mode: the wallet holds no such unspent coin, and cannot tell a coin it spent from one that was never its own";

pub fn is_tx_not_found(e: &AppError) -> bool {
    matches!(e, AppError::NodeRefused { message, code: -1 } if message == "Transaction not found.")
}

/// Whether `e` is hsd's own answer that a transaction is not in its mempool:
/// `getmempoolentry`'s `RPCError(errs.MISC_ERROR, 'Transaction not in
/// mempool.')` (hsd 8.0.0 `lib/node/rpc.js` `getMempoolEntry`), given for a
/// transaction it never had and for one already mined alike.
pub fn is_not_in_mempool(e: &AppError) -> bool {
    matches!(e, AppError::NodeRefused { message, code: -1 } if message == "Transaction not in mempool.")
}

/// Whether the user has opted in to broadcasting through a remote node.
/// Mirrors the `allow_remote_broadcast` setting ("true" / "false", default
/// off). Only meaningful when the chain source is [`ChainSource::RemoteNode`];
/// both the UI gate (`get_write_capability`) and the broadcast boundary
/// (`broadcast_tx_draft`) consult this same rule.
/// The setting that opts in to sending through a remote node.
pub const ALLOW_REMOTE_BROADCAST_KEY: &str = "allow_remote_broadcast";

pub fn remote_broadcast_allowed(settings: &HashMap<String, String>) -> bool {
    settings
        .get(ALLOW_REMOTE_BROADCAST_KEY)
        .map(|s| s.trim() == "true")
        .unwrap_or(false)
}

/// The largest node reply read. `GET /tx/address/:address` has no limit in hsd
/// 8.0.0 (`lib/node/http.js`): it lists every transaction of an address, about
/// 2-3 KB of JSON each, so this holds over 20,000 of them, and 64 full blocks
/// (`MAX_BLOCK_SIZE` is 1 MB) for any single RPC. A reply over it is refused
/// rather than parsed into several times its size in memory.
pub(crate) const NODE_REPLY_MAX_BYTES: usize = 64 * 1024 * 1024;

/// A node reply's body as JSON, at most [`NODE_REPLY_MAX_BYTES`] of it.
pub(crate) async fn read_node_json(resp: reqwest::Response) -> Result<serde_json::Value, String> {
    let body = crate::http::read_capped(resp, NODE_REPLY_MAX_BYTES)
        .await
        .map_err(|e| e.to_string())?;
    serde_json::from_slice(&body).map_err(|e| e.to_string())
}

/// Parse `api-key: <value>` (or `api-key <value>`) from `<prefix>/hsd.conf`.
fn read_hsd_conf_api_key(prefix: &str) -> Option<String> {
    let conf = std::path::Path::new(prefix).join("hsd.conf");
    let text = std::fs::read_to_string(conf).ok()?;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        let Some(rest) = line.strip_prefix("api-key") else {
            continue;
        };
        // The separator must be ':' or whitespace so we don't match e.g.
        // "api-keys" or "api-key-foo".
        let value = if let Some(after) = rest.strip_prefix(':') {
            after.trim()
        } else if rest.starts_with(char::is_whitespace) {
            rest.trim()
        } else {
            continue;
        };
        if !value.is_empty() {
            return Some(value.to_string());
        }
    }
    None
}

/// Reject configurations that would send `api_key` over plaintext HTTP to a
/// non-loopback host. An empty api-key is always allowed (nothing to leak).
/// `https://` is always allowed. Loopback `http://` (127.0.0.1/::1/localhost)
/// is allowed for the common local-node case. Remote `http://` with a key
/// present is refused. `localhost` stays accepted: the client connects it to
/// `127.0.0.1` and past any proxy ([`crate::http::chain_source_client_builder`]).
pub fn guard_transport(node_url: &str, api_key: &str) -> Result<(), AppError> {
    if api_key.is_empty() {
        return Ok(());
    }
    let parsed = url::Url::parse(node_url.trim())
        .map_err(|e| AppError::InvalidInput(format!("node RPC URL is not a valid URL: {e}")))?;
    let scheme = parsed.scheme();
    if scheme == "https" {
        return Ok(());
    }
    if scheme != "http" {
        return Err(AppError::InvalidInput(format!(
            "node RPC URL scheme '{scheme}' is not supported"
        )));
    }
    // http scheme: only loopback is allowed when an api-key is set.
    if crate::http::is_loopback_url(&parsed) {
        Ok(())
    } else {
        Err(AppError::InvalidInput(
            "node RPC api-key must not be sent over plaintext HTTP to a remote host — use https:// or a loopback URL".to_string(),
        ))
    }
}

impl NodeRpcClient {
    /// Construct a client against an explicit node URL / key / source.
    pub fn new(node_url: &str, api_key: &str, source: ChainSource) -> Self {
        Self::try_new(node_url, api_key, source).unwrap_or_else(|_| Self {
            // Fallback for callers that ignore the guard: keep the invalid URL
            // but blank the api-key so it can never be sent in the clear. The
            // subsequent RPC call will fail loudly at request time.
            http: crate::http::chain_source_client_builder(node_url)
                .timeout(Duration::from_secs(30))
                .build()
                .expect("failed to build HTTP client"),
            node_url: node_url.trim_end_matches('/').to_string(),
            api_key: String::new(),
            source,
            spv_wallet: None,
        })
    }

    /// Fallible constructor: rejects configurations that would send the api-key
    /// over plaintext HTTP to a non-loopback host. Loopback `http://` and any
    /// `https://` remain accepted.
    pub fn try_new(node_url: &str, api_key: &str, source: ChainSource) -> Result<Self, AppError> {
        guard_transport(node_url, api_key)?;
        Ok(Self {
            http: crate::http::chain_source_client_builder(node_url)
                .timeout(Duration::from_secs(30))
                .build()
                .expect("failed to build HTTP client"),
            node_url: node_url.trim_end_matches('/').to_string(),
            api_key: api_key.to_string(),
            source,
            spv_wallet: None,
        })
    }

    /// Construct from the Phase 1 non-custodial settings map.
    ///
    /// Reads `node_rpc_url`, `node_rpc_api_key` (through
    /// [`resolve_node_api_key_for_url`]), and `chain_source`.
    pub fn from_settings(settings: &HashMap<String, String>) -> Self {
        let url = settings
            .get("node_rpc_url")
            .map(|s| s.as_str())
            .unwrap_or("http://127.0.0.1:12037");
        let key = resolve_node_api_key_for_url(settings, url);
        let source = ChainSource::from_settings(settings);
        Self::new(url, &key, source)
    }

    /// Construct from a resolved [`EffectiveNodeConfig`] (ADR-001).
    ///
    /// This is the seam Step 2 routes call sites through: the caller resolves
    /// the profile's effective node config (override -> global -> default) and
    /// hands the tuple here, so no path re-reads `node_rpc_url` from global
    /// settings directly.
    pub fn from_effective_config(
        cfg: &crate::noncustodial::node_config::EffectiveNodeConfig,
    ) -> Self {
        Self::new(&cfg.node_rpc_url, &cfg.node_rpc_api_key, cfg.chain_source)
    }

    /// Resolve the effective node config for `profile_id` and build a client.
    ///
    /// The thin wrapper the ADR names: every call site that used to build the
    /// client from global settings uses this instead, so per-profile overrides
    /// take effect uniformly. Propagates [`AppError::NotFound`] for a missing
    /// profile rather than silently defaulting.
    pub fn for_profile(conn: &rusqlite::Connection, profile_id: &str) -> Result<Self, AppError> {
        let cfg =
            crate::noncustodial::node_config::effective_node_config_for_profile(conn, profile_id)?;
        let client = Self::from_effective_config(&cfg);
        if cfg.chain_source != ChainSource::SpvNode {
            return Ok(client);
        }
        Ok(
            match crate::noncustodial::spv_wallet::wallet_url_for_node(&cfg.node_rpc_url) {
                Some(url) => {
                    client.with_spv_wallet(crate::noncustodial::spv_wallet::SpvWallet::new(
                        &url,
                        &cfg.node_rpc_api_key,
                        profile_id,
                    ))
                }
                None => client,
            },
        )
    }

    /// This client with light mode's wallet source (see the `spv_wallet` field).
    pub(crate) fn with_spv_wallet(
        mut self,
        wallet: crate::noncustodial::spv_wallet::SpvWallet,
    ) -> Self {
        self.spv_wallet = Some(wallet);
        self
    }

    /// The light-mode wallet, when this client reads through one.
    pub(crate) fn spv_wallet(&self) -> Option<&crate::noncustodial::spv_wallet::SpvWallet> {
        self.spv_wallet.as_ref()
    }

    /// `getnameinfo`-family params: an SPV node keeps no name tree, and
    /// answers only `safe` lookups, proven by peers against the tree root of
    /// a block at least 12 deep (hsd `rpc.js` `getNameState`).
    fn name_params(&self, arg: &str) -> serde_json::Value {
        if self.source == ChainSource::SpvNode {
            serde_json::json!([arg, true])
        } else {
            serde_json::json!([arg])
        }
    }

    pub fn source(&self) -> ChainSource {
        self.source
    }

    /// The node URL this client actually talks to (after trailing-slash trim).
    ///
    /// A message that names the node must read it from here rather than from
    /// global settings: a profile may resolve to its own endpoint (ADR-001),
    /// and naming the global URL then sends the user to fix a node the failing
    /// request never touched.
    pub fn node_url(&self) -> &str {
        &self.node_url
    }

    /// Test-only accessor for the resolved api-key.
    #[cfg(test)]
    pub fn api_key(&self) -> &str {
        &self.api_key
    }

    /// Perform a JSON-RPC call and deserialize the `result` field into `T`.
    ///
    /// Returns `AppError::Rpc` for protocol-level errors (non-null `error`),
    /// `AppError::Http` for transport failures, and `AppError::Rpc` for a
    /// success envelope that is missing a `result`.
    async fn call<T: DeserializeOwned>(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<T, AppError> {
        let req = RpcRequest { method, params };
        let resp = self
            .http
            .post(&self.node_url)
            .basic_auth("x", Some(&self.api_key))
            .json(&req)
            .send()
            .await?;

        let status = resp.status();
        refuse_unauthorized(status)?;
        // hsd returns the JSON-RPC envelope even for some 4xx (e.g. method
        // errors), so parse the body before treating status as fatal.
        let body = read_node_json(resp)
            .await
            .map_err(|e| AppError::Rpc(format!("{NON_JSON_BODY} (status {status}): {e}")))?;

        let envelope: RpcEnvelope<T> = serde_json::from_value(body.clone())
            .map_err(|e| AppError::Rpc(format!("{MALFORMED_ENVELOPE}: {e}; body={body}")))?;

        if let Some(err) = envelope.error {
            // bweb sends every JSON-RPC answer with HTTP 200 and a numeric
            // `code`; an error object at another status (hsd's 401 for a
            // wrong API key, a proxy's JSON) or without a code is not hsd's
            // answer to the call.
            return Err(match err.code {
                Some(code) if status == reqwest::StatusCode::OK => AppError::NodeRefused {
                    message: err.message,
                    code,
                },
                _ => AppError::Rpc(format!(
                    "{NOT_JSON_RPC_ANSWER} (status {status}): {}",
                    err.message
                )),
            });
        }

        envelope
            .result
            .ok_or_else(|| AppError::Rpc(format!("RPC '{method}' {NO_RESULT}")))
    }

    // --- Chain reads -------------------------------------------------------

    /// `getblockchaininfo` — chain height, sync progress, network.
    pub async fn get_blockchain_info(&self) -> Result<BlockchainInfo, AppError> {
        self.call("getblockchaininfo", serde_json::json!([])).await
    }

    /// `getpeerinfo` — the node's peers and the heights they report.
    pub async fn get_peer_info(&self) -> Result<Vec<PeerInfo>, AppError> {
        self.call("getpeerinfo", serde_json::json!([])).await
    }

    /// `getinfo` — general node info (version, network, height).
    pub async fn get_info(&self) -> Result<serde_json::Value, AppError> {
        self.call("getinfo", serde_json::json!([])).await
    }

    /// `getnameinfo` — on-chain name state (params: `["name"]`).
    pub async fn get_name_info(&self, name: &str) -> Result<serde_json::Value, AppError> {
        self.call("getnameinfo", self.name_params(name)).await
    }

    /// `getnamebyhash` — resolve a nameHash (hex) to its raw name string.
    ///
    /// Handshake stores nameHash-only covenants (REVEAL/REDEEM/REGISTER/UPDATE/
    /// RENEW/TRANSFER) whose payloads don't carry the plaintext name. This RPC
    /// is the way to recover the name from a hash — used when node-only owned
    /// name discovery scans wallet coins and needs to resolve their name.
    ///
    /// Returns `Ok(Some(name))` on success, `Ok(None)` when the node can't
    /// resolve the hash (unknown / not-yet-committed name), and `Err` on a
    /// transport-level failure. hsd may serialize an unresolved hash as either
    /// a JSON `null` result or an error envelope — both degrade to `None` so
    /// callers can fall back to the paired covenant's `rawName` when present.
    pub async fn get_name_by_hash(&self, name_hash_hex: &str) -> Result<Option<String>, AppError> {
        match self
            .call::<serde_json::Value>("getnamebyhash", self.name_params(name_hash_hex))
            .await
        {
            Ok(serde_json::Value::String(name)) if !name.is_empty() => Ok(Some(name)),
            // Non-string / null / missing — hash is unknown to the node.
            Ok(_) => Ok(None),
            // "Method not found" and similar surface as Rpc errors: treat them
            // as "hash not resolvable" so the caller can fall through, rather
            // than aborting the whole discovery pass.
            Err(AppError::Rpc(_) | AppError::NodeRefused { .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// `getnameresource` — current DNS resource for a name (params: `["name"]`).
    pub async fn get_name_resource(&self, name: &str) -> Result<serde_json::Value, AppError> {
        self.call("getnameresource", self.name_params(name)).await
    }

    /// The node's status via the REST route `GET /` (not the `getinfo` RPC,
    /// which says nothing of the indexes): hsd reports there, among others,
    /// `chain.indexers.indexTX` and `chain.indexers.indexAddress`. hsd answers
    /// `GET /tx/address` with an empty list, never an error, when either index
    /// is off, so this is the only way to tell "no history" from "no index".
    pub async fn get_node_status(&self) -> Result<serde_json::Value, AppError> {
        let url = format!("{}/", self.node_url);
        let resp = self
            .http
            .get(&url)
            .basic_auth("x", Some(&self.api_key))
            .send()
            .await?;
        let status = resp.status();
        refuse_unauthorized(status)?;
        let body = read_node_json(resp).await.map_err(|e| {
            AppError::Rpc(format!(
                "node returned non-JSON for its status (status {status}): {e}"
            ))
        })?;
        if !status.is_success() {
            let msg = rest_error_message(&body, "node status lookup failed");
            return Err(AppError::Rpc(format!("{msg} (status {status})")));
        }
        Ok(body)
    }

    /// UTXOs for an address via the node REST route `GET /coin/address/:addr`.
    /// (hsd has NO `getcoinsbyaddress` JSON-RPC on the node — it's wallet-only;
    /// the node serves address coins over REST when `--index-address` is enabled.)
    /// Returns an empty list if the address has no coins, and errors if the
    /// node rejects the request. hsd 8.0.0 without `--index-address` does not
    /// reject it but answers an empty list too: callers that conclude from an
    /// empty list read the node's indexes first
    /// ([`crate::noncustodial::node_rpc::node_indexes`]).
    pub async fn get_coins_by_address(&self, address: &str) -> Result<Vec<NodeCoin>, AppError> {
        if let Some(w) = &self.spv_wallet {
            return w.coins_of_address(address).await;
        }
        let url = format!("{}/coin/address/{}", self.node_url, address);
        let resp = self
            .http
            .get(&url)
            .basic_auth("x", Some(&self.api_key))
            .send()
            .await?;
        let status = resp.status();
        refuse_unauthorized(status)?;
        let body = read_node_json(resp).await.map_err(|e| {
            AppError::Rpc(format!(
                "node returned non-JSON for coins (status {status}): {e}"
            ))
        })?;
        if !status.is_success() {
            // hsd surfaces failures as `{"error":{"message":…}}` (or `{"message":…}`),
            // e.g. when the address index isn't enabled.
            let msg = rest_error_message(&body, "address coin lookup failed");
            return Err(AppError::Rpc(format!("{msg} (status {status})")));
        }
        serde_json::from_value(body)
            .map_err(|e| AppError::Rpc(format!("malformed coins response: {e}")))
    }

    /// `GET /coin/:hash/:index`: the coin with its covenant and value in
    /// dollarydoos, or `None` when it is spent or unknown. (`gettxout` reports
    /// neither the covenant nor a spent coin usefully.)
    pub async fn get_coin(&self, txid: &str, index: u32) -> Result<Option<NodeCoin>, AppError> {
        if let Some(w) = &self.spv_wallet {
            // The wallet cannot tell a coin it spent from one never its own,
            // and `None` reads as "spent": only a held coin is an answer.
            return match w.coin(txid, index).await? {
                Some(c) => Ok(Some(c)),
                None => Err(AppError::Rpc(LIGHT_COIN_UNKNOWN.into())),
            };
        }
        let url = format!("{}/coin/{}/{}", self.node_url, txid, index);
        let resp = self
            .http
            .get(&url)
            .basic_auth("x", Some(&self.api_key))
            .send()
            .await?;
        let status = resp.status();
        refuse_unauthorized(status)?;
        if status == reqwest::StatusCode::NOT_FOUND {
            return hsd_not_found(resp, "coin").await.map(|()| None);
        }
        let body = read_node_json(resp).await.map_err(|e| {
            AppError::Rpc(format!(
                "node returned non-JSON for coin (status {status}): {e}"
            ))
        })?;
        if !status.is_success() {
            let msg = rest_error_message(&body, "coin lookup failed");
            return Err(AppError::Rpc(format!("{msg} (status {status})")));
        }
        // hsd sends a missing coin as an empty 404 (above), never a 200 null:
        // a null here is not hsd's answer, and must not read as "spent".
        if body.is_null() {
            return Err(AppError::Rpc(format!(
                "coin lookup got a null that is not hsd's (status {status})"
            )));
        }
        serde_json::from_value(body)
            .map(Some)
            .map_err(|e| AppError::Rpc(format!("malformed coin response: {e}")))
    }

    /// `gettxout` — a single UTXO by `(txid, vout)`. Returns `None` if the
    /// output is unspent-unknown/spent (hsd yields null `result`).
    pub async fn get_tx_out(
        &self,
        txid: &str,
        index: u32,
    ) -> Result<Option<serde_json::Value>, AppError> {
        // includeMempool=true so freshly-broadcast outputs are visible.
        self.call("gettxout", serde_json::json!([txid, index, true]))
            .await
    }

    /// All transactions touching an address, via the node REST route
    /// `GET /tx/address/:addr`. Requires the node's transaction AND address
    /// indexes (`--index-tx` and `--index-address`) — hsd docs: "Allows
    /// lookup of all transactions involving a certain address."
    ///
    /// Each returned tx is the fully-decoded shape hsd emits for
    /// `GET /tx/:hash`: top-level `hash`, `height`, `time`, `mtime`,
    /// `confirmations`, `inputs[]` (with a resolved `coin { value, address,
    /// covenant, height }` for non-coinbase spends), and `outputs[]` (with
    /// `value`, `address`, `covenant { type, action, items }`). Unconfirmed
    /// txs surface as `height: -1`, `block: null`, `confirmations: 0`.
    ///
    /// Returns an empty vec when the address has no history. On non-2xx we
    /// try to parse hsd's `{error:{message}}` envelope and surface a specific
    /// "address index not enabled" error the frontend can gate on — mirrors
    /// the shape used by `get_coins_by_address`.
    pub async fn get_txs_by_address(
        &self,
        address: &str,
    ) -> Result<Vec<serde_json::Value>, AppError> {
        if let Some(w) = &self.spv_wallet {
            return w.txs_of_address(address).await;
        }
        let url = format!("{}/tx/address/{}", self.node_url, address);
        let resp = self
            .http
            .get(&url)
            .basic_auth("x", Some(&self.api_key))
            .send()
            .await?;
        let status = resp.status();
        refuse_unauthorized(status)?;
        let body = read_node_json(resp).await.map_err(|e| {
            AppError::Rpc(format!(
                "node returned non-JSON for tx-by-address (status {status}): {e}"
            ))
        })?;
        if !status.is_success() {
            let msg = rest_error_message(&body, "tx-by-address lookup failed");
            // hsd surfaces the index-disabled case with a message like
            // "Address indexing not enabled." — normalize it so the UI can
            // detect it uniformly across hsd versions.
            let lc = msg.to_ascii_lowercase();
            if lc.contains("address index")
                || lc.contains("indexing")
                || lc.contains("--index-address")
            {
                return Err(AppError::Rpc(format!(
                    "address index not enabled on this hsd node: {msg} (status {status})"
                )));
            }
            return Err(AppError::Rpc(format!("{msg} (status {status})")));
        }
        match body {
            serde_json::Value::Array(arr) => Ok(arr),
            // Some proxies wrap the array in `{ result: [...] }` — accept it.
            serde_json::Value::Object(mut obj) => {
                if let Some(serde_json::Value::Array(arr)) = obj.remove("result") {
                    Ok(arr)
                } else {
                    Err(AppError::Rpc(
                        "tx-by-address returned non-array body".to_string(),
                    ))
                }
            }
            _ => Err(AppError::Rpc(
                "tx-by-address returned non-array body".to_string(),
            )),
        }
    }

    /// `getrawtransaction` with verbose=1 — full decoded tx by hash.
    pub async fn get_raw_transaction(&self, txid: &str) -> Result<serde_json::Value, AppError> {
        if let Some(w) = &self.spv_wallet {
            // Never hsd's "Transaction not found.": the wallet learns a tx it
            // broadcast only once a block carries it, so its absence is no
            // verdict on the mempool.
            return w
                .raw_transaction(txid)
                .await?
                .ok_or_else(|| AppError::Rpc(LIGHT_TX_UNSEEN.into()));
        }
        self.call("getrawtransaction", serde_json::json!([txid, 1]))
            .await
    }

    /// `getmempoolentry` — hsd's mempool entry for `txid` (hsd 8.0.0
    /// `lib/node/rpc.js` `entryToJSON`): `size` (sigop-adjusted vsize),
    /// `fee` (HNS), `time` (when it entered this mempool, unix seconds),
    /// `descendantsize` (vbytes) and `descendantfees` (doos) among others. A
    /// transaction the node does not hold, mined or not, is hsd's
    /// `Transaction not in mempool.` ([`is_not_in_mempool`]).
    pub async fn get_mempool_entry(&self, txid: &str) -> Result<serde_json::Value, AppError> {
        self.call("getmempoolentry", serde_json::json!([txid]))
            .await
    }

    /// Full decoded tx by hash via hsd's REST `GET /tx/:hash`.
    ///
    /// Unlike the JSON-RPC `getrawtransaction` verbose path, this route
    /// resolves historical prevouts through the tx-index, so `fee` and
    /// `inputs[].coin { value, address, covenant, height }` are populated
    /// even for confirmed txs whose inputs are already spent (the RPC path
    /// silently omits them because those UTXOs left the current coin set).
    ///
    /// Returns `Ok(Value::Null)` for an unknown tx (hsd's empty HTTP 404), an
    /// error for a 200 that carries no transaction object. Requires the node's
    /// transaction index (`--index-tx`); an index-disabled error is
    /// normalized into an `AppError::Rpc` whose message contains the
    /// phrase `"tx index not enabled"` so callers can detect it uniformly
    /// across hsd versions (mirrors the address-index normalization above).
    pub async fn get_tx_by_hash(&self, txid: &str) -> Result<serde_json::Value, AppError> {
        if let Some(w) = &self.spv_wallet {
            return w
                .tx_as_node(txid)
                .await?
                .ok_or_else(|| AppError::Rpc(LIGHT_TX_UNSEEN.into()));
        }
        let url = format!("{}/tx/{}", self.node_url, txid);
        let resp = self
            .http
            .get(&url)
            .basic_auth("x", Some(&self.api_key))
            .send()
            .await?;
        let status = resp.status();
        refuse_unauthorized(status)?;
        if status == reqwest::StatusCode::NOT_FOUND {
            return hsd_not_found(resp, "tx-by-hash")
                .await
                .map(|()| serde_json::Value::Null);
        }
        let body = read_node_json(resp).await.map_err(|e| {
            AppError::Rpc(format!(
                "node returned non-JSON for tx-by-hash (status {status}): {e}"
            ))
        })?;
        if !status.is_success() {
            let msg = rest_error_message(&body, "tx-by-hash lookup failed");
            // Normalize the index-disabled error so callers can detect it
            // uniformly (matches the address-index pattern above).
            let lc = msg.to_ascii_lowercase();
            if lc.contains("transaction index")
                || lc.contains("tx index")
                || lc.contains("--index-tx")
            {
                return Err(AppError::Rpc(format!(
                    "tx index not enabled on this hsd node: {msg} (status {status})"
                )));
            }
            return Err(AppError::Rpc(format!("{msg} (status {status})")));
        }
        // Accept the bare tx object or a `{ result: {...} }` wrapper. hsd
        // sends an unknown tx as an empty 404 (above), never a 200 null:
        // anything but an object here is not hsd's answer, and must not
        // read as "unknown".
        let tx = match body {
            serde_json::Value::Object(mut obj) => match obj.remove("result") {
                Some(inner) => inner,
                None => serde_json::Value::Object(obj),
            },
            other => other,
        };
        if tx.is_object() {
            Ok(tx)
        } else {
            Err(AppError::Rpc(format!(
                "tx-by-hash lookup got a reply that is not hsd's (status {status}): {tx}"
            )))
        }
    }

    /// `getblockhash` — the block hash at `height`, hex in hsd's internal byte
    /// order. Unlike Bitcoin, hsd does not reverse hashes for RPC display, so
    /// the hex is fed straight back to `getblock` or decoded as-is into a
    /// covenant (see `commands::names::renewal_block`).
    pub async fn get_block_hash(&self, height: i64) -> Result<String, AppError> {
        self.call("getblockhash", serde_json::json!([height])).await
    }

    /// `getblock` (verbose + verboseTx) — full block with decoded transactions.
    ///
    /// hsd returns `{ hash, height, tx: [ { hash, inputs, outputs: [ { value,
    /// address: { hash, version, string }, covenant: { type, action, items } }
    /// ] } ] }` when called with `(hash, true, true)`. Used by the chain
    /// scanner to index BID/REVEAL covenants per block without a per-tx
    /// `getrawtransaction` roundtrip.
    pub async fn get_block(&self, hash: &str) -> Result<serde_json::Value, AppError> {
        self.call("getblock", serde_json::json!([hash, true, true]))
            .await
    }

    /// `generatetoaddress` — mine `nblocks` to `address`. Regtest/simnet only;
    /// used by the live-node integration tests to advance auction phases on
    /// demand. Returns the array of mined block hashes.
    pub async fn generate_to_address(
        &self,
        nblocks: u32,
        address: &str,
    ) -> Result<serde_json::Value, AppError> {
        self.call("generatetoaddress", serde_json::json!([nblocks, address]))
            .await
    }

    /// `stop` — ask the node to shut down gracefully. Works for any reachable
    /// node (one we spawned OR one the user started), unlike killing our child
    /// handle. The connection may drop as the node exits, so a transport error is
    /// treated as success.
    pub async fn stop(&self) -> Result<(), AppError> {
        match self
            .call::<serde_json::Value>("stop", serde_json::json!([]))
            .await
        {
            Ok(_) | Err(AppError::Http(_)) => Ok(()),
            Err(e) => Err(e),
        }
    }

    // --- Broadcast (write) -------------------------------------------------

    /// `sendrawtransaction` — broadcast an already-signed, hex-encoded tx.
    ///
    /// Returns the txid hex on success. Refuses to broadcast when the configured
    /// chain source is read-only (`Explorer`), so a misconfigured profile can
    /// never silently drop a signed transaction.
    pub async fn send_raw_transaction(&self, raw_tx_hex: &str) -> Result<String, AppError> {
        // Light mode sends through the app's own SPV node, which relays to
        // its peers; an SPV node without the profile's wallet stays read-only.
        if !self.source.can_broadcast() && self.spv_wallet.is_none() {
            return Err(AppError::InvalidInput(
                "chain source is read-only; broadcasting is disabled".to_string(),
            ));
        }
        self.call("sendrawtransaction", serde_json::json!([raw_tx_hex]))
            .await
    }

    /// `estimatesmartfee` — suggested fee rate, returned in **dollarydoos per
    /// byte** (floored to the 1 doo/byte relay minimum).
    ///
    /// hsd returns `{ "fee": <HNS per kvB>, "blocks": n }` (and some variants a
    /// bare number). Many nodes (regtest, freshly-synced) have no estimate and
    /// return a non-positive value or an error; callers must treat any error as
    /// "use the fixed default rate" rather than failing the operation.
    pub async fn estimate_smart_fee(&self, blocks: u32) -> Result<u64, AppError> {
        let v: serde_json::Value = self
            .call("estimatesmartfee", serde_json::json!([blocks]))
            .await?;
        let rate_hns_per_kvb = v
            .get("fee")
            .and_then(|f| f.as_f64())
            .or_else(|| v.as_f64())
            .ok_or_else(|| AppError::Rpc("estimatesmartfee: no fee in response".into()))?;
        if !(rate_hns_per_kvb.is_finite()) || rate_hns_per_kvb <= 0.0 {
            return Err(AppError::Rpc(
                "estimatesmartfee: no estimate available".into(),
            ));
        }
        // HNS/kvB -> doos/kvB (×1e6) -> doos/byte (÷1000). Floor at the relay
        // minimum (1 doo/byte, == send::MIN_FEE_RATE_PER_BYTE).
        let doos_per_byte = ((rate_hns_per_kvb * 1_000_000.0) / 1000.0).floor() as i64;
        Ok((doos_per_byte.max(1)) as u64)
    }

    // --- Reorg control (TEST ONLY) -----------------------------------------
    //
    // These wrap hsd's `invalidateblock`/`reconsiderblock` RPCs, which let a
    // regtest node rewind and replay its chain on demand. They exist SOLELY so
    // the live-node integration tests can drive real reorgs (confirmation
    // state-machine, coinbase immaturity after unmine). They are `#[cfg(test)]`
    // so the shipped wallet can NEVER rewind a user's chain — there is no code
    // path that reaches them outside `cargo test`.

    /// `invalidateblock` — mark `hash` (and every block built on top of it)
    /// invalid, rewinding the best chain to its parent. Regtest/simnet only.
    #[cfg(test)]
    pub async fn invalidate_block(&self, hash: &str) -> Result<(), AppError> {
        // hsd returns a JSON `null` result on success, which `call` reports as
        // "returned no result". Treat that specific miss as success and only
        // propagate genuine RPC errors.
        void_rpc(
            self.call::<serde_json::Value>("invalidateblock", serde_json::json!([hash]))
                .await,
        )
    }

    /// `setmocktime` — set the node's clock to `time` (seconds). hsd keeps it
    /// as an offset that goes on ticking; `0` sets the clock itself to 0 and
    /// stalls mining, so only ever move it forward. Regtest only.
    #[cfg(test)]
    pub async fn set_mock_time(&self, time: u64) -> Result<(), AppError> {
        void_rpc(
            self.call::<serde_json::Value>("setmocktime", serde_json::json!([time]))
                .await,
        )
    }

    /// `reconsiderblock` — clear the invalid mark set by [`invalidate_block`],
    /// letting the node reconnect the previously-rejected branch. Regtest only.
    #[cfg(test)]
    pub async fn reconsider_block(&self, hash: &str) -> Result<(), AppError> {
        void_rpc(
            self.call::<serde_json::Value>("reconsiderblock", serde_json::json!([hash]))
                .await,
        )
    }
}

/// Normalize a void JSON-RPC call (one whose success payload is a JSON `null`).
///
/// `call` requires a non-null `result`; for `invalidateblock`/`reconsiderblock`
/// that `null` is success, not an error. Map the "returned no result" miss to
/// `Ok(())` and surface every other RPC failure verbatim.
#[cfg(test)]
fn void_rpc(res: Result<serde_json::Value, AppError>) -> Result<(), AppError> {
    match res {
        Ok(_) => Ok(()),
        Err(AppError::Rpc(msg)) if msg.contains(NO_RESULT) => Ok(()),
        Err(e) => Err(e),
    }
}

/// One peer of `getpeerinfo` (extra fields ignored). hsd sends
/// `startingheight` (the peer's height when it connected) and `bestheight`
/// (the height it has announced since, `-1` until hsd learns one).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PeerInfo {
    #[serde(default)]
    pub startingheight: Option<i64>,
    #[serde(default)]
    pub bestheight: Option<i64>,
}

/// The network's height as the node's peers report it: the highest height
/// any peer announced, when that is above the node's own `height`. `None`
/// with no peers, or none ahead of the node.
pub fn network_height(peers: &[PeerInfo], height: i64) -> Option<i64> {
    peers
        .iter()
        .flat_map(|p| [p.startingheight, p.bestheight])
        .flatten()
        .max()
        .filter(|&h| h > height)
}

/// Minimal typed view of `getblockchaininfo` (extra fields ignored).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlockchainInfo {
    /// Current best chain height.
    pub blocks: i64,
    /// Header height. hsd does not sync headers first and reports its own
    /// chain height here (`headers: this.chain.height`), so for hsd this is
    /// never the network's height; [`network_height`] reads the peers instead.
    #[serde(default)]
    pub headers: Option<i64>,
    /// 0.0..=1.0 sync progress. hsd sends this all-lowercase
    /// (`verificationprogress`), which the struct's camelCase `rename_all` would
    /// otherwise miss — so name it explicitly.
    #[serde(default, rename = "verificationprogress")]
    pub verification_progress: Option<f64>,
    /// Network name reported by hsd: `"main"` / `"testnet"` / `"regtest"` /
    /// `"simnet"`. Optional to stay tolerant of older node builds, but hsd
    /// always populates it — used by the readiness gate to reject a node
    /// that's on a different network from the active wallet profile.
    #[serde(default)]
    pub chain: Option<String>,
    /// Best block hash.
    #[serde(default)]
    pub bestblockhash: Option<String>,
    /// Median time past of the tip — what a time-locked transaction is
    /// judged against for the next block. `None` when the node's reply has
    /// no such field: unknown, never a time to judge a lock time by.
    #[serde(default)]
    pub mediantime: Option<u64>,
}

impl BlockchainInfo {
    /// Whether the node has reached the chain tip. See [`chain_synced`] for
    /// the rule and the meaning of `assume_when_unknown`.
    pub fn is_synced(&self, assume_when_unknown: bool) -> bool {
        chain_synced(
            self.blocks,
            self.headers,
            self.verification_progress,
            assume_when_unknown,
        )
    }

    /// Whether this node may decide which of `network`'s coins are spent: it
    /// reports itself synced and, where hsd's own `chain.synced` rule asks for
    /// it, its tip is recent. `network` is a profile's network name; one this
    /// build does not know gets the stricter rule.
    ///
    /// [`Self::is_synced`] alone cannot tell: hsd reports `headers == blocks`,
    /// and its time-based progress clears the floor while the tip is days old.
    /// `mediantime` is the only tip time `getblockchaininfo` sends. It lags the
    /// tip by about an hour, which only refuses a little sooner, and a reply
    /// without it is refused on the networks that have this rule.
    pub fn is_current(&self, network: &str, now_secs: u64) -> bool {
        use crate::noncustodial::network::Network;
        let tip_is_recent = matches!(
            Network::from_str_opt(network),
            Some(Network::Regtest | Network::Simnet)
        ) || self
            .mediantime
            .is_some_and(|t| now_secs.saturating_sub(t) <= MAX_TIP_AGE_SECS);
        self.is_synced(/* assume_when_unknown */ true) && tip_is_recent
    }
}

/// hsd's `maxTipAge` on main and testnet (`protocol/networks.js`); on regtest
/// and simnet blocks come when someone mines, and it is effectively unlimited.
const MAX_TIP_AGE_SECS: u64 = 12 * 60 * 60;

/// This machine's clock, for [`BlockchainInfo::is_current`].
pub fn unix_now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Loose floor below which a `blocks == headers` match is distrusted as
/// "headers not yet at the real tip" (see `chain_synced`'s ~8%-verified case).
const HEADERS_MATCH_PROGRESS_FLOOR: f64 = 0.999;
/// Progress gate used when the node reports no header height to compare against.
const PROGRESS_ONLY_SYNCED_GATE: f64 = 0.9999;

/// The one "is this node synced?" rule, shared by the read/write gates, the
/// node-status probe and the remote-node connection check.
///
/// The chain tip is the ground truth: when the node reports a header height and
/// the applied `blocks` have caught up to it (`blocks >= headers`), the node is
/// synced. `verificationprogress` is only a corroborating signal here, because
/// it can plateau just under 1.0 (e.g. ~0.9997) even after the tip is reached,
/// which used to leave a fully caught-up node stuck below the old
/// `>= 0.9999` gate. We still reject the "`blocks == headers` but far behind"
/// case — a node only ~8% verified hasn't downloaded the real headers yet — by
/// requiring progress (when reported) to clear a loose `>= 0.999` floor before
/// trusting the headers match.
///
/// When headers are absent (older builds, or a node that doesn't report them),
/// fall back to `verificationprogress >= 0.9999`. A reported header height of 0
/// means the node has no sync target yet and is never "synced". When the node
/// reports neither headers nor progress (regtest with a single miner), the
/// answer is `assume_when_unknown`: callers gating spends on a configured node
/// pass `true` so regtest keeps working, while a first-contact probe of an
/// unknown remote node passes `false`.
pub fn chain_synced(
    blocks: i64,
    headers: Option<i64>,
    verification_progress: Option<f64>,
    assume_when_unknown: bool,
) -> bool {
    match headers {
        // No sync target yet — never synced.
        Some(h) if h <= 0 => false,
        // Headers known: the tip is ground truth. Require the applied blocks to
        // have caught up, and (when progress is reported) that it clears the
        // loose floor so a "blocks == headers but only 8% verified" node — one
        // whose headers aren't at the real tip yet — is still rejected.
        Some(h) => {
            blocks >= h
                && verification_progress
                    .map(|p| p >= HEADERS_MATCH_PROGRESS_FLOOR)
                    .unwrap_or(true)
        }
        // No headers to compare — fall back to the progress-only gate, then to
        // the caller's default when nothing is reported at all.
        None => match verification_progress {
            Some(p) => p >= PROGRESS_ONLY_SYNCED_GATE,
            None => assume_when_unknown,
        },
    }
}

/// Minimal typed view of a node coin from `GET /coin/address/:addr`.
///
/// Only the fields the UTXO sync / draft builder depends on are typed; the rest
/// of hsd's coin shape is ignored by serde.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct NodeCoin {
    /// Funding transaction hash (hex).
    #[serde(rename = "hash")]
    pub txid: String,
    /// Output index within the funding tx.
    #[serde(rename = "index")]
    pub vout: u32,
    /// Value in dollarydoos.
    pub value: i64,
    /// Output script (hex).
    #[serde(default)]
    pub script: Option<String>,
    /// Address the coin pays to.
    #[serde(default)]
    pub address: Option<String>,
    /// Block height the coin was confirmed at, `-1` in the mempool; hsd always
    /// sends it (see [`NodeCoin::mined_height`]).
    #[serde(default)]
    pub height: Option<i64>,
    /// Confirmations (0 = mempool).
    #[serde(default)]
    pub confirmations: Option<i64>,
    /// Whether the coin is part of a coinbase (maturity rules apply).
    #[serde(default)]
    pub coinbase: Option<bool>,
    /// Covenant attached to the output (name operations live here). hsd shapes
    /// this as `{ "type": <u8>, "action": "<NAME>", "items": ["<hex>", ...] }`.
    #[serde(default)]
    pub covenant: Option<NodeCovenant>,
}

/// The name's owner coin in a `getnameinfo.info` reply (`owner.hash`,
/// `owner.index`). `None` when the reply names none, or names an index that
/// is no output index (above `u32`). The one reading of it: the redeem
/// builder and the Redeem button (`commands::draft_ctx`) and the Shakedex
/// jobs (`shakedex_jobs::owner_of`, which refuses a `None`) all go through
/// it, so they cannot disagree on a malformed reply.
pub(crate) fn name_owner_outpoint(info: &serde_json::Value) -> Option<(&str, u32)> {
    let owner = info.get("owner")?;
    let hash = owner.get("hash")?.as_str()?;
    let index = u32::try_from(owner.get("index")?.as_u64()?).ok()?;
    Some((hash, index))
}

/// Whether `a` and `b` are one outpoint. hsd's hashes are lowercase hex; the
/// comparison does not rest on it.
pub(crate) fn same_outpoint(a: (&str, u32), b: (&str, u32)) -> bool {
    a.0.eq_ignore_ascii_case(b.0) && a.1 == b.1
}

impl NodeCoin {
    /// The block the coin was mined in, `None` in the mempool. hsd always
    /// sends `height`, -1 for a mempool coin (`Coin.getJSON`): a reply
    /// without it, or with any other negative number, is not hsd's answer and
    /// must not decide where a coin is.
    pub fn mined_height(&self) -> Result<Option<i64>, AppError> {
        mined_height(self.height, || {
            format!("the height of coin {}:{}", self.txid, self.vout)
        })
    }
}

/// A height as hsd sends it for a coin or a transaction: the block it was
/// mined in, or -1 in the mempool (`None`). Anything else, or no height at
/// all, is not hsd's answer: an error naming `what` was not reported.
pub fn mined_height(
    height: Option<i64>,
    what: impl FnOnce() -> String,
) -> Result<Option<i64>, AppError> {
    match height {
        Some(-1) => Ok(None),
        Some(h) if h >= 0 => Ok(Some(h)),
        _ => Err(AppError::Rpc(format!("node did not report {}", what()))),
    }
}

/// The node refused the API key (HTTP 401): say so, and where to fix it,
/// instead of "non-JSON body". Still not hsd's verdict on any transaction, so
/// a transport error like any other.
pub(crate) fn refuse_unauthorized(status: reqwest::StatusCode) -> Result<(), AppError> {
    if status == reqwest::StatusCode::UNAUTHORIZED {
        return Err(AppError::Rpc(
            "the node refused the API key (HTTP 401): set the node's API key in \
             Settings → Connections"
                .into(),
        ));
    }
    Ok(())
}

/// The message of a failed REST reply: hsd sends `{"error":{"message":…}}`
/// (or `{"message":…}`); `fallback` when it has neither. Only the wording of
/// an error already returned; it decides nothing.
fn rest_error_message<'a>(body: &'a serde_json::Value, fallback: &'a str) -> &'a str {
    body.get("error")
        .and_then(|e| e.get("message"))
        .and_then(|m| m.as_str())
        .or_else(|| body.get("message").and_then(|m| m.as_str()))
        .unwrap_or(fallback)
}

/// Whether a 404 is hsd's own "not found": hsd answers a missing coin or
/// transaction with `res.json(404)`, which sends no body. A 404 with a body —
/// a proxy's error page, or bweb's reply to a route it does not have — says
/// nothing about the coin or transaction, so it is an error, never "spent"
/// or "unknown".
async fn hsd_not_found(resp: reqwest::Response, what: &str) -> Result<(), AppError> {
    let body = crate::http::read_capped(resp, NODE_REPLY_MAX_BYTES)
        .await
        .map_err(|e| AppError::Rpc(format!("{what} lookup got a 404 that is not hsd's: {e}")))?;
    if body.iter().all(u8::is_ascii_whitespace) {
        Ok(())
    } else {
        Err(AppError::Rpc(format!(
            "{what} lookup got a 404 that is not hsd's (it has a body)"
        )))
    }
}

/// Minimal typed view of an output covenant from a node coin.
///
/// `type` is the numeric covenant type (0 = NONE, others are name ops); the
/// `items` are the covenant's raw hex pushdata. Verified against hsd
/// `lib/covenants/covenant.js` JSON shape.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct NodeCovenant {
    /// Numeric covenant type (hsd `covenant.type`).
    #[serde(rename = "type")]
    pub kind: u8,
    /// Symbolic action name (e.g. "NONE", "OPEN", "BID", "REVEAL", ...).
    #[serde(default)]
    pub action: Option<String>,
    /// Raw covenant items as hex strings.
    #[serde(default)]
    pub items: Vec<String>,
}

/// What the chain source means for a send through `node_url`: the source is only
/// a label, so a node off this machine is remote whatever it says. A URL that
/// does not parse counts as off this machine.
pub fn send_source(source: ChainSource, node_url: &str) -> ChainSource {
    let on_this_machine = url::Url::parse(node_url.trim())
        .map(|u| crate::http::is_loopback_url(&u))
        .unwrap_or(false);
    if source == ChainSource::LocalNode && !on_this_machine {
        ChainSource::RemoteNode
    } else {
        source
    }
}

/// The gates every send passes before a signed transaction leaves the
/// wallet — the user's broadcast and the sync job's rebroadcast alike:
///
/// - the chain source can broadcast at all (Explorer and an SPV node without
///   the profile's light-mode wallet are read-only);
/// - a remote node also needs the user's "Allow sending via remote node"
///   opt-in, so no code path broadcasts through someone else's node without
///   it. Remote is decided by [`send_source`];
/// - the node is on the wallet's own chain
///   ([`broadcast_network_guard_with_client`]).
pub async fn broadcast_gates(
    client: &dyn crate::noncustodial::node_rpc::NodeRpc,
    settings: &HashMap<String, String>,
    expected_network: Option<&str>,
) -> Result<(), AppError> {
    if !client.source().can_broadcast() {
        if !client.light_wallet() {
            return Err(AppError::InvalidInput(
                "chain source is read-only; broadcasting is disabled".to_string(),
            ));
        }
        // Light mode proves the coins through the profile's wallet on the
        // SPV node: none there yet, no send (spec 2026-12-07 R6).
        if !client.light_wallet_exists().await? {
            return Err(AppError::InvalidInput(
                "light mode is not set up for this wallet yet: Sync once first; the transaction was not sent".to_string(),
            ));
        }
    }
    if send_source(client.source(), client.node_url()) == ChainSource::RemoteNode
        && !remote_broadcast_allowed(settings)
    {
        return Err(AppError::InvalidInput(
            "sending via remote node is disabled; choose Remote node and enable \"Allow sending via remote node\" in Settings → Connections"
                .to_string(),
        ));
    }
    broadcast_network_guard_with_client(client, expected_network).await
}

/// Refuse to broadcast unless the node confirms it is on the wallet's chain.
/// The chain step of [`broadcast_gates`], kept separate so it can be tested
/// against a mock without an `AppState`.
///
/// Unlike the read gates, where `None` from `network_check` means "unknown"
/// and a read goes on, this is the money path and fails closed: a probe that
/// fails, a reply without `chain` (hsd 8 always sends it), or a draft whose
/// profile has no network all refuse the send.
pub async fn broadcast_network_guard_with_client(
    client: &dyn crate::noncustodial::node_rpc::NodeRpc,
    expected_network: Option<&str>,
) -> Result<(), AppError> {
    const NOT_SENT: &str =
        "refusing to broadcast; the transaction was not sent and the draft is unchanged";
    let unconfirmed = |why: &str| {
        AppError::InvalidInput(format!(
            "could not confirm the node's network ({why}) \u{2014} {NOT_SENT}"
        ))
    };
    let Some(expected) = expected_network else {
        return Err(unconfirmed("this wallet's network is not known"));
    };
    let info = client
        .get_blockchain_info()
        .await
        .map_err(|e| unconfirmed(&e.to_string()))?;
    match crate::noncustodial::network::network_check(Some(expected), info.chain.as_deref()) {
        Some(true) => Ok(()),
        Some(false) => Err(cross_network_refusal(
            info.chain.as_deref(),
            expected,
            NOT_SENT,
        )),
        None => Err(unconfirmed("the node did not report its chain")),
    }
}

/// The refusal a cross-network node earns, with what the caller was about to do.
///
/// Two guards raise it — the sync path and the broadcast path — and each used
/// to spell it out, so the sentence the user reads depended on which one fired
/// first. `consequence` is the only part that legitimately differs: what did
/// not happen, and what state was left alone.
pub fn cross_network_refusal(
    reported: Option<&str>,
    expected: &str,
    consequence: &str,
) -> AppError {
    // Wording only: the refusal stands whether or not the node named its
    // network.
    let reported = reported.unwrap_or("unknown");
    AppError::InvalidInput(format!(
        "node is on network '{reported}' but this wallet is '{expected}' — {consequence}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chain_source_parses_and_gates_broadcast() {
        assert_eq!(
            ChainSource::from_setting("local_node"),
            ChainSource::LocalNode
        );
        assert_eq!(
            ChainSource::from_setting("remote_node"),
            ChainSource::RemoteNode
        );
        assert_eq!(ChainSource::from_setting("explorer"), ChainSource::Explorer);
        // Unknown values fall back to the safe local default.
        assert_eq!(ChainSource::from_setting("garbage"), ChainSource::LocalNode);

        assert!(ChainSource::LocalNode.can_broadcast());
        assert!(ChainSource::RemoteNode.can_broadcast());
        assert!(!ChainSource::Explorer.can_broadcast());
        // SPV mode is read-only in Namehold — no UTXO tracking, no sending.
        // The broadcast boundary refuses it too (defense-in-depth), not just
        // the UI write-capability gate.
        assert!(!ChainSource::SpvNode.can_broadcast());
    }

    #[test]
    fn chain_synced_uses_headers_tip_then_progress_then_callers_default() {
        // Headers are ground truth: blocks caught up to the tip is synced even
        // when verificationprogress plateaus just under 1.0. This is the
        // regression guard for the "stuck at 99.9%" bug — a fully caught-up
        // node must not be judged unsynced because progress sits at ~0.9997.
        assert!(chain_synced(1_000, Some(1_000), Some(0.9997), false));
        assert!(chain_synced(1_000, Some(1_000), Some(0.999), false));
        assert!(chain_synced(1_000, Some(1_000), Some(0.9999), false));
        assert!(chain_synced(1_000, Some(1_000), Some(1.0), false));
        // ...but "blocks == headers while only ~8% verified" still isn't synced:
        // the headers themselves aren't at the real tip yet.
        assert!(!chain_synced(1_000, Some(1_000), Some(0.08), true));
        assert!(!chain_synced(1_000, Some(1_000), Some(0.9989), true));
        // Genuinely behind the header tip is never synced, regardless of progress.
        assert!(!chain_synced(500, Some(1_000), Some(1.0), true));
        assert!(!chain_synced(500, Some(1_000), None, true));
        // Headers known but no progress reported: trust the headers match.
        assert!(chain_synced(1_000, Some(1_000), None, false));
        // headers == 0 means "no sync target yet" — never synced.
        assert!(!chain_synced(0, Some(0), None, true));
        // No headers to compare: fall back to the progress-only gate.
        assert!(chain_synced(1_000, None, Some(0.9999), false));
        assert!(!chain_synced(1_000, None, Some(0.9997), true));
        // Nothing reported at all: the caller decides.
        assert!(chain_synced(10, None, None, true));
        assert!(!chain_synced(10, None, None, false));
    }

    /// hsd's real shape: `headers == blocks`, progress over the floor for days
    /// after the tip stops moving. The tip's age decides on main and testnet.
    #[test]
    fn a_node_is_current_only_with_a_recent_tip_where_hsd_asks_for_one() {
        const NOW: u64 = 1_800_000_000;
        const HOUR: u64 = 3600;
        let info = |progress, mediantime| BlockchainInfo {
            blocks: 500,
            headers: Some(500),
            verification_progress: Some(progress),
            chain: None,
            bestblockhash: None,
            mediantime,
        };
        for network in ["main", "mainnet", "testnet", "some-future-network"] {
            let current = |t| info(0.9995, t).is_current(network, NOW);
            assert!(current(Some(NOW - HOUR)), "{network}");
            assert!(current(Some(NOW - 12 * HOUR)), "{network}: the limit");
            assert!(!current(Some(NOW - 12 * HOUR - 1)), "{network}");
            assert!(!current(Some(NOW - 48 * HOUR)), "{network}");
            assert!(!current(None), "{network}: no tip time");
            // A clock behind the node's is no lag.
            assert!(current(Some(NOW + HOUR)), "{network}");
        }
        for network in ["regtest", "simnet"] {
            assert!(info(1.0, None).is_current(network, NOW), "{network}");
            assert!(
                info(1.0, Some(NOW - 1000 * HOUR)).is_current(network, NOW),
                "{network}: nobody mined for a while"
            );
        }
        // Recent or not, a node that says it is behind is behind.
        assert!(!info(0.08, Some(NOW)).is_current("main", NOW));
        assert!(!info(0.08, None).is_current("regtest", NOW));
    }

    #[test]
    fn blockchain_info_is_synced_delegates_to_chain_synced() {
        // Behind the header tip → not synced (progress can't override the tip).
        let behind = BlockchainInfo {
            blocks: 500,
            headers: Some(1_000),
            verification_progress: None,
            chain: Some("main".to_string()),
            bestblockhash: None,
            ..Default::default()
        };
        assert!(!behind.is_synced(true));
        // A far-behind node claiming 100% progress is still not synced.
        let behind_but_full_progress = BlockchainInfo {
            verification_progress: Some(1.0),
            ..behind.clone()
        };
        assert!(!behind_but_full_progress.is_synced(false));
        // Caught up to the tip (blocks == headers) → synced, even when
        // verificationprogress plateaus just under 1.0.
        let caught_up = BlockchainInfo {
            blocks: 1_000,
            verification_progress: Some(0.9997),
            ..behind
        };
        assert!(caught_up.is_synced(false));
    }

    #[test]
    fn remote_broadcast_allowed_defaults_off_and_requires_literal_true() {
        let mut s = HashMap::new();
        assert!(!remote_broadcast_allowed(&s), "missing key must mean off");
        s.insert("allow_remote_broadcast".to_string(), "false".to_string());
        assert!(!remote_broadcast_allowed(&s));
        s.insert("allow_remote_broadcast".to_string(), "1".to_string());
        assert!(
            !remote_broadcast_allowed(&s),
            "only the literal \"true\" opts in"
        );
        s.insert("allow_remote_broadcast".to_string(), " true ".to_string());
        assert!(remote_broadcast_allowed(&s), "whitespace is tolerated");
    }

    #[test]
    fn node_mode_from_setting() {
        assert_eq!(NodeMode::from_setting("spv"), NodeMode::Spv);
        assert_eq!(NodeMode::from_setting("full"), NodeMode::Full);
        // Unknown values default to Full.
        assert_eq!(NodeMode::from_setting("bogus"), NodeMode::Full);
        assert_eq!(NodeMode::from_setting(""), NodeMode::Full);
    }

    #[test]
    fn node_mode_is_spv() {
        assert!(NodeMode::Spv.is_spv());
        assert!(!NodeMode::Full.is_spv());
    }

    #[test]
    fn node_mode_as_str() {
        assert_eq!(NodeMode::Spv.as_str(), "spv");
        assert_eq!(NodeMode::Full.as_str(), "full");
    }

    #[test]
    fn resolve_node_mode_from_settings() {
        let mut settings = HashMap::new();
        assert_eq!(resolve_node_mode(&settings), NodeMode::Full); // default

        settings.insert("node_mode".to_string(), "spv".to_string());
        assert_eq!(resolve_node_mode(&settings), NodeMode::Spv);

        settings.insert("node_mode".to_string(), "full".to_string());
        assert_eq!(resolve_node_mode(&settings), NodeMode::Full);
    }

    /// Spec 2026-10-24 R10: a network's own mode wins; a network never set
    /// falls back to the app-wide mode, and to full with neither.
    #[test]
    fn a_networks_own_mode_wins_over_the_app_wide_one() {
        let mut settings = HashMap::new();
        assert_eq!(
            resolve_node_mode_for(&settings, Some(Network::Main)),
            NodeMode::Full
        );
        settings.insert("node_mode".to_string(), "spv".to_string());
        assert_eq!(
            resolve_node_mode_for(&settings, Some(Network::Main)),
            NodeMode::Spv
        );
        settings.insert("node_mode.regtest".to_string(), "full".to_string());
        assert_eq!(
            resolve_node_mode_for(&settings, Some(Network::Regtest)),
            NodeMode::Full
        );
        assert_eq!(
            resolve_node_mode_for(&settings, Some(Network::Main)),
            NodeMode::Spv
        );
        assert_eq!(resolve_node_mode_for(&settings, None), NodeMode::Spv);
    }

    /// Autostart follows the same rule, and only an explicit "false" turns it
    /// off, as the app-wide setting always did.
    #[test]
    fn a_networks_own_autostart_wins_over_the_app_wide_one() {
        let mut settings = HashMap::new();
        assert!(autostart_hsd_for(&settings, Network::Main));
        settings.insert("autostart_hsd".to_string(), "false".to_string());
        assert!(!autostart_hsd_for(&settings, Network::Main));
        settings.insert("autostart_hsd.regtest".to_string(), "true".to_string());
        assert!(autostart_hsd_for(&settings, Network::Regtest));
        assert!(!autostart_hsd_for(&settings, Network::Main));
    }

    #[test]
    fn from_settings_uses_defaults_when_missing() {
        let settings = HashMap::new();
        let client = NodeRpcClient::from_settings(&settings);
        assert_eq!(client.node_url, "http://127.0.0.1:12037");
        assert_eq!(client.api_key, "");
        assert_eq!(client.source, ChainSource::LocalNode);
    }

    #[test]
    fn from_settings_reads_overrides_and_trims_trailing_slash() {
        let mut settings = HashMap::new();
        settings.insert(
            "node_rpc_url".to_string(),
            "https://10.0.0.5:13037/".to_string(),
        );
        settings.insert("node_rpc_api_key".to_string(), "secret".to_string());
        settings.insert("chain_source".to_string(), "remote_node".to_string());
        let client = NodeRpcClient::from_settings(&settings);
        assert_eq!(client.node_url, "https://10.0.0.5:13037");
        assert_eq!(client.api_key, "secret");
        assert_eq!(client.source, ChainSource::RemoteNode);
    }

    #[test]
    fn from_settings_spv_mode() {
        let mut settings = HashMap::new();
        settings.insert("node_mode".to_string(), "spv".to_string());
        // Default chain_source (local_node) + spv mode → SpvNode
        let client = NodeRpcClient::from_settings(&settings);
        assert_eq!(client.source, ChainSource::SpvNode);

        // Remote node + spv mode → SpvNode
        settings.insert("chain_source".to_string(), "remote_node".to_string());
        let client = NodeRpcClient::from_settings(&settings);
        assert_eq!(client.source, ChainSource::SpvNode);

        // Explorer + spv mode → Explorer (explorer overrides)
        settings.insert("chain_source".to_string(), "explorer".to_string());
        let client = NodeRpcClient::from_settings(&settings);
        assert_eq!(client.source, ChainSource::Explorer);
    }

    /// A loopback URL on any network's default RPC port is a leftover
    /// default, whichever network it names.
    #[test]
    fn a_loopback_url_on_a_default_port_is_a_default() {
        for url in [
            "http://127.0.0.1:12037",
            "http://localhost:13037/",
            "https://127.0.0.1:14037",
            "http://[::1]:15037",
        ] {
            assert!(is_default_loopback_rpc_url(url), "{url}");
        }
    }

    /// Anything else is a choice: a port no network uses by default, a host
    /// that is not loopback, or a URL with no port to compare.
    #[test]
    fn a_custom_port_or_another_host_is_not_a_default() {
        for url in [
            "http://127.0.0.1:9999",
            "https://node.example.com:12037",
            "http://192.168.1.5:14037",
            "http://127.0.0.1",
            "",
        ] {
            assert!(!is_default_loopback_rpc_url(url), "{url}");
        }
    }

    /// Only the local label is overruled: a read-only source stays read-only
    /// wherever its URL points, or the opt-in would make it able to send.
    #[test]
    fn send_source_counts_a_local_label_off_this_machine_as_remote_and_nothing_else() {
        use ChainSource::*;
        let off = "https://node.example:12037";
        assert_eq!(send_source(LocalNode, off), RemoteNode);
        assert_eq!(send_source(LocalNode, "not a url"), RemoteNode);
        assert_eq!(send_source(LocalNode, "http://127.0.0.1:12037"), LocalNode);
        assert_eq!(
            send_source(RemoteNode, "http://127.0.0.1:12037"),
            RemoteNode
        );
        assert_eq!(send_source(Explorer, off), Explorer);
        assert_eq!(send_source(SpvNode, off), SpvNode);
    }

    #[test]
    fn guard_transport_blocks_remote_http_with_key() {
        // Remote http + api-key is refused (would leak the key in cleartext).
        assert!(guard_transport("http://10.0.0.5:13037", "secret").is_err());
        // https to a remote host is fine.
        assert!(guard_transport("https://10.0.0.5:13037", "secret").is_ok());
        // Loopback http is fine (the common local-node case).
        assert!(guard_transport("http://127.0.0.1:12037", "secret").is_ok());
        assert!(guard_transport("http://localhost:12037", "secret").is_ok());
        // A host that only starts like one is remote.
        assert!(guard_transport("http://localhost.evil.example:12037", "secret").is_err());
        assert!(guard_transport("http://127.0.0.1.evil.example:12037", "secret").is_err());
        // No api-key: nothing to leak, anything goes.
        assert!(guard_transport("http://10.0.0.5:13037", "").is_ok());
    }

    #[test]
    fn new_blanks_key_for_remote_http_to_avoid_cleartext_leak() {
        // `new` (infallible) must never keep an api-key it would send over
        // plaintext http to a remote host — it blanks it as a safe fallback.
        let client = NodeRpcClient::new("http://10.0.0.5:13037", "secret", ChainSource::RemoteNode);
        assert_eq!(client.api_key, "", "remote-http api-key must be dropped");
        // https keeps the key.
        let ok = NodeRpcClient::new("https://10.0.0.5:13037", "secret", ChainSource::RemoteNode);
        assert_eq!(ok.api_key, "secret");
    }

    #[test]
    fn guard_transport_allows_ipv6_loopback_http() {
        // [::1] is loopback — an api-key over http to it stays on the machine.
        assert!(guard_transport("http://[::1]:12037", "secret").is_ok());
    }

    #[test]
    fn guard_transport_rejects_scheme_other_than_http_or_https() {
        // A non-http(s) scheme with a key present is refused outright.
        assert!(guard_transport("ftp://10.0.0.5:13037", "secret").is_err());
        assert!(guard_transport("ws://127.0.0.1:12037", "secret").is_err());
    }

    #[test]
    fn guard_transport_rejects_http_with_no_host() {
        // A URL with no host (e.g. `http:///path`) is not loopback → rejected.
        assert!(guard_transport("http:///path", "secret").is_err());
    }

    #[tokio::test]
    async fn explorer_source_refuses_broadcast() {
        let client = NodeRpcClient::new("http://127.0.0.1:12037", "", ChainSource::Explorer);
        let err = client.send_raw_transaction("deadbeef").await.unwrap_err();
        match err {
            AppError::InvalidInput(msg) => assert!(msg.contains("read-only")),
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn estimate_smart_fee_scales_hns_per_kvb_to_doos_per_byte() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("POST", "/")
            .with_header("content-type", "application/json")
            .with_body(r#"{"result":{"fee":0.1,"blocks":6},"error":null,"id":1}"#)
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        // 0.1 HNS/kvB -> 100000 doos/kvB -> 100 doos/byte.
        assert_eq!(client.estimate_smart_fee(6).await.unwrap(), 100);
    }

    #[tokio::test]
    async fn estimate_smart_fee_errors_when_no_estimate() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("POST", "/")
            .with_body(r#"{"result":{"fee":0,"blocks":6},"error":null,"id":1}"#)
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        assert!(client.estimate_smart_fee(6).await.is_err());
    }

    #[test]
    fn blockchain_info_deserializes_minimal() {
        // Field names match hsd's actual getblockchaininfo output — note
        // `verificationprogress` is ALL lowercase (not camelCase).
        let json = serde_json::json!({
            "blocks": 12345,
            "headers": 12345,
            "verificationprogress": 0.9999,
            "bestblockhash": "abc123",
            "extraFieldWeIgnore": true
        });
        let info: BlockchainInfo = serde_json::from_value(json).unwrap();
        assert_eq!(info.blocks, 12345);
        assert_eq!(info.headers, Some(12345));
        assert_eq!(info.verification_progress, Some(0.9999));
        assert_eq!(info.bestblockhash.as_deref(), Some("abc123"));
    }

    #[test]
    fn node_coin_deserializes_with_renames() {
        let json = serde_json::json!({
            "version": 0,
            "height": 100,
            "value": 5000000,
            "address": "hs1qexample",
            "hash": "ffee00",
            "index": 2,
            "script": "0014abcd",
            "confirmations": 6,
            "coinbase": false
        });
        let coin: NodeCoin = serde_json::from_value(json).unwrap();
        assert_eq!(coin.txid, "ffee00");
        assert_eq!(coin.vout, 2);
        assert_eq!(coin.value, 5_000_000);
        assert_eq!(coin.address.as_deref(), Some("hs1qexample"));
        assert_eq!(coin.script.as_deref(), Some("0014abcd"));
        assert_eq!(coin.confirmations, Some(6));
        assert_eq!(coin.coinbase, Some(false));
    }

    #[test]
    fn rpc_envelope_error_parses() {
        let json = serde_json::json!({
            "result": null,
            "error": { "message": "Name not found.", "code": -1 },
            "id": 1
        });
        let env: RpcEnvelope<serde_json::Value> = serde_json::from_value(json).unwrap();
        assert!(env.result.is_none());
        let err = env.error.unwrap();
        assert_eq!(err.message, "Name not found.");
        assert_eq!(err.code, Some(-1));
    }

    #[tokio::test]
    async fn txs_by_address_returns_decoded_array() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("GET", "/tx/address/hs1qexample")
            .with_header("content-type", "application/json")
            .with_body(
                r#"[
                  {"hash":"aa","height":10,"time":1000,"confirmations":3,
                   "inputs":[{"prevout":{"hash":"pp","index":0},
                              "coin":{"value":500000000,"address":"hs1qmine",
                                      "covenant":{"type":0,"items":[]}}}],
                   "outputs":[{"value":100000000,"address":"hs1qdest",
                               "covenant":{"type":0,"action":"NONE","items":[]}}]}
                ]"#,
            )
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let txs = client.get_txs_by_address("hs1qexample").await.unwrap();
        assert_eq!(txs.len(), 1);
        assert_eq!(txs[0]["hash"], "aa");
        assert_eq!(txs[0]["inputs"][0]["coin"]["address"], "hs1qmine");
    }

    #[tokio::test]
    async fn txs_by_address_empty_is_ok() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("GET", "/tx/address/hs1qnone")
            .with_body("[]")
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let txs = client.get_txs_by_address("hs1qnone").await.unwrap();
        assert!(txs.is_empty());
    }

    #[tokio::test]
    async fn node_status_is_read_from_the_rest_root() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("GET", "/")
            .with_body(r#"{"chain":{"indexers":{"indexTX":true,"indexAddress":false}}}"#)
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let v = client.get_node_status().await.unwrap();
        assert_eq!(v["chain"]["indexers"]["indexAddress"], false);
    }

    #[tokio::test]
    async fn txs_by_address_flags_index_disabled() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("GET", "/tx/address/hs1qx")
            .with_status(400)
            .with_body(r#"{"error":{"message":"Address indexing not enabled."}}"#)
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let err = client.get_txs_by_address("hs1qx").await.unwrap_err();
        match err {
            AppError::Rpc(msg) => assert!(
                msg.contains("address index not enabled"),
                "unexpected: {msg}"
            ),
            other => panic!("expected Rpc, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn txs_by_address_flags_index_disabled_variant_wordings() {
        // Cover each of the three substring matches independently: the
        // `--index-address` phrasing and the bare `address index` phrasing.
        for phrasing in [
            "please pass --index-address to enable this",
            "The address index is not turned on.",
        ] {
            let mut server = mockito::Server::new_async().await;
            let body = format!(r#"{{"error":{{"message":"{phrasing}"}}}}"#);
            let _m = server
                .mock("GET", "/tx/address/hs1qw")
                .with_status(400)
                .with_body(body)
                .create_async()
                .await;
            let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
            let err = client.get_txs_by_address("hs1qw").await.unwrap_err();
            match err {
                AppError::Rpc(msg) => assert!(
                    msg.contains("address index not enabled"),
                    "phrasing `{phrasing}` did not normalize: {msg}"
                ),
                other => panic!("expected Rpc, got {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn txs_by_address_surfaces_unrelated_errors_verbatim() {
        // Non-index-related error must NOT be rewritten as "address index...".
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("GET", "/tx/address/hs1qerr")
            .with_status(500)
            .with_body(r#"{"error":{"message":"internal explosion"}}"#)
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let err = client.get_txs_by_address("hs1qerr").await.unwrap_err();
        match err {
            AppError::Rpc(msg) => {
                assert!(msg.contains("internal explosion"));
                assert!(!msg.contains("address index not enabled"));
            }
            other => panic!("expected Rpc, got {other:?}"),
        }
    }

    // ── get_tx_by_hash (REST /tx/:hash) ──────────────────────────────────

    #[tokio::test]
    async fn tx_by_hash_returns_decoded_object_with_fee() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("GET", "/tx/aabbccdd")
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"hash":"aabbccdd","height":10,"time":1000,"confirmations":3,
                    "fee":12000,
                    "inputs":[{"prevout":{"hash":"pp","index":0},
                               "coin":{"value":500000,"address":"hs1qmine",
                                       "covenant":{"type":0,"items":[]}}}],
                    "outputs":[{"value":488000,"address":"hs1qdest",
                                "covenant":{"type":0,"action":"NONE","items":[]}}]}"#,
            )
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let tx = client.get_tx_by_hash("aabbccdd").await.unwrap();
        assert_eq!(tx["hash"], "aabbccdd");
        assert_eq!(tx["fee"], 12000);
        assert_eq!(tx["inputs"][0]["coin"]["value"], 500000);
    }

    #[tokio::test]
    async fn tx_by_hash_computes_fee_from_coins_when_fee_absent() {
        // The exact bug case: hsd omits top-level `fee` but provides
        // resolved input coins. compute_tx_fee_and_total should derive it.
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("GET", "/tx/nofee")
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"hash":"nofee","height":5,"time":500,"confirmations":1,
                    "inputs":[{"coin":{"value":1000}},{"coin":{"value":2000}}],
                    "outputs":[{"value":1500},{"value":1300}]}"#,
            )
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let tx = client.get_tx_by_hash("nofee").await.unwrap();
        assert!(!tx.is_null());
        // Fee should be computed as (1000+2000) - (1500+1300) = 200
        let (fee, total_out) = crate::commands::read::compute_tx_fee_and_total(&tx);
        assert_eq!(fee, Some(200));
        assert_eq!(total_out, 2800);
    }

    #[tokio::test]
    async fn tx_by_hash_404_returns_null() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("GET", "/tx/unknown")
            .with_status(404)
            .with_body("")
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let result = client.get_tx_by_hash("unknown").await.unwrap();
        assert!(result.is_null());
    }

    #[tokio::test]
    async fn tx_by_hash_flags_index_disabled() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("GET", "/tx/someid")
            .with_status(400)
            .with_body(r#"{"error":{"message":"Transaction indexing (--index-tx) not enabled."}}"#)
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let err = client.get_tx_by_hash("someid").await.unwrap_err();
        match err {
            AppError::Rpc(msg) => {
                assert!(msg.contains("tx index not enabled"), "unexpected: {msg}")
            }
            other => panic!("expected Rpc, got {other:?}"),
        }
    }

    // ------------------------------------------------------------------
    // Coverage-focused tests: hsd.conf api-key parsing, guard_transport,
    // RPC method wrappers, node REST error paths.
    // ------------------------------------------------------------------

    /// Create a fresh empty directory under `std::env::temp_dir()` and
    /// return its path. Cleanup is best-effort; not required for correctness
    /// of the tests.
    fn fresh_tmp_dir(tag: &str) -> std::path::PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("namehold-rpc-test-{tag}-{pid}-{nanos}-{n}"));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn write_hsd_conf(dir: &std::path::Path, content: &str) {
        std::fs::write(dir.join("hsd.conf"), content).unwrap();
    }

    #[test]
    fn read_hsd_conf_api_key_parses_colon_and_whitespace_forms() {
        let dir = fresh_tmp_dir("colon");
        write_hsd_conf(&dir, "api-key: colonform\n");
        assert_eq!(
            read_hsd_conf_api_key(dir.to_str().unwrap()),
            Some("colonform".to_string())
        );

        let dir = fresh_tmp_dir("ws");
        write_hsd_conf(&dir, "api-key wsform\n");
        assert_eq!(
            read_hsd_conf_api_key(dir.to_str().unwrap()),
            Some("wsform".to_string())
        );
    }

    #[test]
    fn read_hsd_conf_api_key_skips_comments_and_other_keys() {
        let dir = fresh_tmp_dir("skip");
        // Comments and near-miss keys must be ignored; the real value later
        // in the file wins.
        write_hsd_conf(
            &dir,
            "# api-key: commented\napi-keys: notmine\napi-key-foo: nope\napi-key: real\n",
        );
        assert_eq!(
            read_hsd_conf_api_key(dir.to_str().unwrap()),
            Some("real".to_string())
        );
    }

    #[test]
    fn read_hsd_conf_api_key_returns_none_when_empty_or_absent() {
        // Missing file entirely.
        let dir = fresh_tmp_dir("missing");
        assert_eq!(read_hsd_conf_api_key(dir.to_str().unwrap()), None);

        // File present but no api-key line.
        let dir = fresh_tmp_dir("nokey");
        write_hsd_conf(&dir, "network: main\n");
        assert_eq!(read_hsd_conf_api_key(dir.to_str().unwrap()), None);

        // api-key with empty value → None.
        let dir = fresh_tmp_dir("empty");
        write_hsd_conf(&dir, "api-key: \n");
        assert_eq!(read_hsd_conf_api_key(dir.to_str().unwrap()), None);
    }

    #[test]
    fn resolve_node_api_key_prefers_explicit_setting() {
        let mut settings = HashMap::new();
        settings.insert("node_rpc_api_key".to_string(), "explicit".to_string());
        assert_eq!(resolve_node_api_key(&settings), "explicit");
    }

    #[test]
    fn resolve_node_api_key_falls_back_to_hsd_conf_when_prefix_set() {
        let dir = fresh_tmp_dir("resolve");
        write_hsd_conf(&dir, "api-key: fromconf\n");

        let mut settings = HashMap::new();
        settings.insert("hsd_prefix".to_string(), dir.to_str().unwrap().to_string());
        assert_eq!(resolve_node_api_key(&settings), "fromconf");
    }

    #[test]
    fn resolve_node_api_key_empty_when_no_prefix_and_no_explicit() {
        // Bare settings must NOT touch the filesystem — determinism.
        let settings = HashMap::new();
        assert_eq!(resolve_node_api_key(&settings), "");
    }

    #[test]
    fn resolve_node_api_key_empty_when_prefix_missing_file() {
        let dir = fresh_tmp_dir("nofile");
        // No hsd.conf written.
        let mut settings = HashMap::new();
        settings.insert("hsd_prefix".to_string(), dir.to_str().unwrap().to_string());
        assert_eq!(resolve_node_api_key(&settings), "");
    }

    #[test]
    fn try_new_rejects_remote_http_with_key() {
        // Fallible constructor surfaces the guard error instead of blanking.
        let result =
            NodeRpcClient::try_new("http://10.0.0.5:13037", "secret", ChainSource::RemoteNode);
        assert!(result.is_err());
    }

    #[test]
    fn try_new_accepts_loopback_and_https() {
        assert!(
            NodeRpcClient::try_new("http://127.0.0.1:12037", "secret", ChainSource::LocalNode)
                .is_ok()
        );
        assert!(NodeRpcClient::try_new(
            "https://10.0.0.5:13037",
            "secret",
            ChainSource::RemoteNode
        )
        .is_ok());
    }

    #[test]
    fn source_returns_configured_chain_source() {
        let client = NodeRpcClient::new("http://127.0.0.1:12037", "", ChainSource::Explorer);
        assert_eq!(client.source(), ChainSource::Explorer);

        let client = NodeRpcClient::new("http://127.0.0.1:12037", "", ChainSource::SpvNode);
        assert_eq!(client.source(), ChainSource::SpvNode);
    }

    // --- call() error branches ---

    #[tokio::test]
    async fn call_surfaces_rpc_error_envelope() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("POST", "/")
            .with_body(r#"{"result":null,"error":{"message":"boom","code":-32601},"id":1}"#)
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let err = client.get_info().await.unwrap_err();
        match err {
            AppError::NodeRefused { message, code } => {
                assert_eq!((message.as_str(), code), ("boom", -32601));
            }
            other => panic!("expected NodeRefused, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn call_errors_on_non_json_body() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("POST", "/")
            .with_body("<<not json>>")
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let err = client.get_info().await.unwrap_err();
        match err {
            AppError::Rpc(msg) => assert!(msg.contains("non-JSON")),
            other => panic!("expected Rpc, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn call_errors_on_malformed_envelope() {
        let mut server = mockito::Server::new_async().await;
        // Valid JSON but not the RPC envelope shape: `error` is a bare string
        // instead of `{message, code}` (RpcEnvelope will fail to deserialize).
        let _m = server
            .mock("POST", "/")
            .with_body(r#"{"result":null,"error":"just a string","id":1}"#)
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let err = client.get_info().await.unwrap_err();
        match err {
            AppError::Rpc(msg) => assert!(msg.contains("malformed RPC envelope")),
            other => panic!("expected Rpc, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn call_errors_on_missing_result_and_no_error() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("POST", "/")
            .with_body(r#"{"result":null,"error":null,"id":1}"#)
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let err = client.get_info().await.unwrap_err();
        match err {
            AppError::Rpc(msg) => assert!(msg.contains("returned no result")),
            other => panic!("expected Rpc, got {other:?}"),
        }
    }

    #[test]
    fn debug_output_redacts_the_api_key() {
        let client = NodeRpcClient::new(
            "https://node.example:12037",
            "s3cret-key",
            ChainSource::RemoteNode,
        );
        let dbg = format!("{client:?}");
        assert!(!dbg.contains("s3cret-key"), "api key leaked: {dbg}");
        assert!(dbg.contains("<redacted>"));
        assert!(dbg.contains("https://node.example:12037"));
        assert!(dbg.contains("RemoteNode"));
    }

    // --- void test-only RPCs (hsd answers `null` on success) ---

    async fn void_rpc_server(method: &str, body: &str) -> (mockito::ServerGuard, mockito::Mock) {
        let mut server = mockito::Server::new_async().await;
        let m = server
            .mock("POST", "/")
            .match_body(mockito::Matcher::PartialJson(
                serde_json::json!({ "method": method }),
            ))
            .with_body(body)
            .expect(1)
            .create_async()
            .await;
        (server, m)
    }

    const NULL_RESULT: &str = r#"{"result":null,"error":null,"id":1}"#;
    const REFUSED: &str =
        r#"{"result":null,"error":{"message":"Block not found.","code":-1},"id":1}"#;

    #[tokio::test]
    async fn void_rpcs_treat_a_null_result_as_success() {
        let (server, m) = void_rpc_server("invalidateblock", NULL_RESULT).await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        client.invalidate_block("ab").await.unwrap();
        m.assert_async().await;

        let (server, m) = void_rpc_server("reconsiderblock", NULL_RESULT).await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        client.reconsider_block("ab").await.unwrap();
        m.assert_async().await;

        let (server, m) = void_rpc_server("setmocktime", NULL_RESULT).await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        client.set_mock_time(1_700_000_000).await.unwrap();
        m.assert_async().await;
    }

    #[tokio::test]
    async fn void_rpcs_accept_a_non_null_result() {
        let (server, m) =
            void_rpc_server("setmocktime", r#"{"result":true,"error":null,"id":1}"#).await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        client.set_mock_time(1_700_000_000).await.unwrap();
        m.assert_async().await;
    }

    #[tokio::test]
    async fn void_rpcs_surface_a_node_refusal() {
        for method in ["invalidateblock", "reconsiderblock", "setmocktime"] {
            let (server, _m) = void_rpc_server(method, REFUSED).await;
            let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
            let res = match method {
                "invalidateblock" => client.invalidate_block("ab").await,
                "reconsiderblock" => client.reconsider_block("ab").await,
                _ => client.set_mock_time(1).await,
            };
            match res {
                Err(AppError::NodeRefused { message, code }) => {
                    assert_eq!(
                        (message.as_str(), code),
                        ("Block not found.", -1),
                        "{method}"
                    );
                }
                other => panic!("{method}: expected NodeRefused, got {other:?}"),
            }
        }
    }

    #[test]
    fn void_rpc_keeps_rpc_errors_other_than_no_result() {
        let err = void_rpc(Err(AppError::Rpc("node returned non-JSON body".into()))).unwrap_err();
        assert!(matches!(err, AppError::Rpc(m) if m.contains("non-JSON")));
    }

    // --- RPC method wrappers (POST /) ---

    #[tokio::test]
    async fn get_info_returns_result_value() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("POST", "/")
            .with_body(r#"{"result":{"version":"3.0.0","network":"main"},"error":null,"id":1}"#)
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let info = client.get_info().await.unwrap();
        assert_eq!(info["version"], "3.0.0");
    }

    #[tokio::test]
    async fn get_blockchain_info_deserializes_response() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("POST", "/")
            .with_body(
                r#"{"result":{"blocks":42,"headers":42,"verificationprogress":1.0,
                              "chain":"main","bestblockhash":"cafe"},
                    "error":null,"id":1}"#,
            )
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let info = client.get_blockchain_info().await.unwrap();
        assert_eq!(info.blocks, 42);
        assert_eq!(info.chain.as_deref(), Some("main"));
    }

    #[tokio::test]
    async fn get_name_info_returns_name_state() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("POST", "/")
            .with_body(
                r#"{"result":{"info":{"name":"example","state":"CLOSED"}},"error":null,"id":1}"#,
            )
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let v = client.get_name_info("example").await.unwrap();
        assert_eq!(v["info"]["state"], "CLOSED");
    }

    #[tokio::test]
    async fn get_name_by_hash_returns_some_on_string_result() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("POST", "/")
            .with_body(r#"{"result":"resolvedname","error":null,"id":1}"#)
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let name = client.get_name_by_hash("aa11").await.unwrap();
        assert_eq!(name, Some("resolvedname".to_string()));
    }

    #[tokio::test]
    async fn get_name_by_hash_returns_none_on_empty_string_result() {
        // Empty string → treated as None per the `!name.is_empty()` guard.
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("POST", "/")
            .with_body(r#"{"result":"","error":null,"id":1}"#)
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        assert_eq!(client.get_name_by_hash("dead").await.unwrap(), None);
    }

    #[tokio::test]
    async fn get_name_by_hash_returns_none_on_non_string_result() {
        // Numeric result → non-string arm of the match → Ok(None).
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("POST", "/")
            .with_body(r#"{"result":42,"error":null,"id":1}"#)
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        assert_eq!(client.get_name_by_hash("dead").await.unwrap(), None);
    }

    #[tokio::test]
    async fn get_name_by_hash_swallows_rpc_error_as_none() {
        // "Method not found" surfaces as Rpc; downgraded to Ok(None).
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("POST", "/")
            .with_body(r#"{"result":null,"error":{"message":"unknown hash","code":-8},"id":1}"#)
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        assert_eq!(client.get_name_by_hash("dead").await.unwrap(), None);
    }

    #[tokio::test]
    async fn get_name_by_hash_propagates_transport_error() {
        // A transport-level failure (not Rpc) must propagate as Err.
        let client = NodeRpcClient::new("http://127.0.0.1:1", "", ChainSource::LocalNode);
        let result = client.get_name_by_hash("dead").await;
        assert!(result.is_err());
        // Verify it's NOT swallowed as None.
        match result.unwrap_err() {
            AppError::Http(_) => {} // expected
            other => panic!("expected Http, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn get_name_resource_returns_dns_resource() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("POST", "/")
            .with_body(r#"{"result":{"records":[]},"error":null,"id":1}"#)
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let v = client.get_name_resource("example").await.unwrap();
        assert!(v["records"].is_array());
    }

    #[tokio::test]
    async fn get_tx_out_returns_option() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("POST", "/")
            .with_body(r#"{"result":{"value":100000000,"address":"hs1qx"},"error":null,"id":1}"#)
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let out = client.get_tx_out("aa", 0).await.unwrap();
        assert!(out.is_some());
        assert_eq!(out.unwrap()["value"], 100000000);
    }

    #[tokio::test]
    async fn get_raw_transaction_returns_verbose_tx() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("POST", "/")
            .with_body(r#"{"result":{"hash":"aa","hex":"deadbeef"},"error":null,"id":1}"#)
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let v = client.get_raw_transaction("aa").await.unwrap();
        assert_eq!(v["hex"], "deadbeef");
    }

    #[tokio::test]
    async fn get_block_hash_returns_hash_string() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("POST", "/")
            .with_body(r#"{"result":"cafebabe","error":null,"id":1}"#)
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        assert_eq!(client.get_block_hash(100).await.unwrap(), "cafebabe");
    }

    #[tokio::test]
    async fn get_block_returns_decoded_block() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("POST", "/")
            .with_body(r#"{"result":{"hash":"cafe","height":10,"tx":[]},"error":null,"id":1}"#)
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let block = client.get_block("cafe").await.unwrap();
        assert_eq!(block["height"], 10);
    }

    #[tokio::test]
    async fn generate_to_address_returns_block_hashes() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("POST", "/")
            .with_body(r#"{"result":["hash1","hash2"],"error":null,"id":1}"#)
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let hashes = client.generate_to_address(2, "hs1qminer").await.unwrap();
        assert_eq!(hashes.as_array().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn stop_treats_transport_error_as_success() {
        // Point at an unbound port — the transport error is mapped to Ok(())
        // because a node that shuts down mid-request typically drops the conn.
        let client = NodeRpcClient::new("http://127.0.0.1:1", "", ChainSource::LocalNode);
        assert!(client.stop().await.is_ok());
    }

    #[tokio::test]
    async fn stop_propagates_rpc_errors() {
        // `result:null + error:null` → "no result" Rpc error; stop() only
        // swallows Ok and Http errors, so Rpc propagates.
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("POST", "/")
            .with_body(r#"{"result":null,"error":null,"id":1}"#)
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let result = client.stop().await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn stop_returns_ok_on_success_body() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("POST", "/")
            .with_body(r#"{"result":"Stopping.","error":null,"id":1}"#)
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        assert!(client.stop().await.is_ok());
    }

    /// Only hsd's own JSON-RPC answer is a refusal: bweb sends every one with
    /// HTTP 200 and a numeric `code`. hsd's 401 for a wrong API key, an error
    /// object without a code, or JSON from a proxy at another status say
    /// nothing about the transaction — reading them as a refusal would give
    /// a sent purchase up as lost.
    #[tokio::test]
    async fn only_hsds_own_json_rpc_error_is_a_rejection() {
        let cases = [
            (
                200,
                r#"{"result":null,"error":{"message":"Invalid hex string.","code":-3},"id":1}"#,
                true,
            ),
            (
                401,
                r#"{"error":{"type":"Error","message":"Unauthorized."}}"#,
                false,
            ),
            (
                200,
                r#"{"result":null,"error":{"message":"refused"},"id":1}"#,
                false,
            ),
            (
                502,
                r#"{"result":null,"error":{"message":"bad gateway","code":-1},"id":1}"#,
                false,
            ),
        ];
        for (status, body, rejected) in cases {
            let mut server = mockito::Server::new_async().await;
            let _m = server
                .mock("POST", "/")
                .with_status(status)
                .with_body(body)
                .create_async()
                .await;
            let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
            let err = client.send_raw_transaction("aabbcc").await.unwrap_err();
            assert_eq!(is_node_rejection(&err), rejected, "{status} {body}: {err}");
        }
    }

    /// hsd's refusal is a type of its own, made only by `call` from hsd's
    /// envelope: an `AppError::Rpc` built anywhere else is never taken for
    /// one, whatever its words — even words that look like hsd's.
    #[test]
    fn only_hsds_envelope_makes_a_node_refusal() {
        for msg in [
            "Transaction not found. (code -1)",
            "TX rejected: bad-txns-inputs-missingorspent (code -25)",
            "anything else",
        ] {
            let e = AppError::Rpc(msg.into());
            assert!(!is_node_rejection(&e), "{msg}");
            assert!(!is_tx_not_found(&e), "{msg}");
        }
        let refused = AppError::NodeRefused {
            message: "Transaction not found.".into(),
            code: -1,
        };
        assert!(is_node_rejection(&refused));
        assert!(is_tx_not_found(&refused));
        assert_eq!(
            refused.to_string(),
            "Node RPC error: Transaction not found. (code -1)",
            "the UI reads the same words as before"
        );
        let other = AppError::NodeRefused {
            message: "Transaction not found.".into(),
            code: -5,
        };
        assert!(is_node_rejection(&other));
        assert!(
            !is_tx_not_found(&other),
            "hsd sends it with MISC_ERROR (-1)"
        );
    }

    #[tokio::test]
    async fn send_raw_transaction_succeeds_when_broadcast_allowed() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("POST", "/")
            .with_body(r#"{"result":"deadbeeftxid","error":null,"id":1}"#)
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let txid = client.send_raw_transaction("aabbcc").await.unwrap();
        assert_eq!(txid, "deadbeeftxid");
    }

    // --- get_coins_by_address (REST endpoint) ---

    #[tokio::test]
    async fn get_coins_by_address_returns_empty_on_empty_array() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("GET", "/coin/address/hs1qempty")
            .with_body("[]")
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let coins = client.get_coins_by_address("hs1qempty").await.unwrap();
        assert!(coins.is_empty());
    }

    #[tokio::test]
    async fn get_coins_by_address_returns_decoded_coins() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("GET", "/coin/address/hs1qhas")
            .with_body(
                r#"[{"version":0,"height":100,"value":5000,"address":"hs1qhas",
                     "hash":"aa","index":0,"script":"0014","coinbase":false,
                     "confirmations":6}]"#,
            )
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let coins = client.get_coins_by_address("hs1qhas").await.unwrap();
        assert_eq!(coins.len(), 1);
        assert_eq!(coins[0].txid, "aa");
        assert_eq!(coins[0].value, 5000);
    }

    #[tokio::test]
    async fn get_coins_by_address_errors_on_non_success() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("GET", "/coin/address/hs1qbad")
            .with_status(400)
            .with_body(r#"{"error":{"message":"Address indexing not enabled."}}"#)
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let err = client.get_coins_by_address("hs1qbad").await.unwrap_err();
        match err {
            AppError::Rpc(msg) => assert!(msg.contains("Address indexing not enabled")),
            other => panic!("expected Rpc, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn get_coins_by_address_errors_on_non_json() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("GET", "/coin/address/hs1qgarbage")
            .with_body("<<garbage>>")
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let err = client
            .get_coins_by_address("hs1qgarbage")
            .await
            .unwrap_err();
        match err {
            AppError::Rpc(msg) => assert!(msg.contains("non-JSON")),
            other => panic!("expected Rpc, got {other:?}"),
        }
    }

    // --- get_coin (REST `/coin/:hash/:index`) and mediantime ---

    #[tokio::test]
    async fn get_coin_returns_coin_with_covenant() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("GET", "/coin/aa11/0")
            .with_status(200)
            .with_body(
                r#"{
        "version":0,"height":120,"value":1000000,"address":"hs1qexample","coinbase":false,
        "hash":"aa11","index":0,"covenant":{"type":10,"action":"FINALIZE","items":["00"]}}"#,
            )
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "k", ChainSource::LocalNode);
        let coin = client.get_coin("aa11", 0).await.unwrap().unwrap();
        assert_eq!(coin.value, 1_000_000);
        assert_eq!(coin.covenant.unwrap().kind, 10);
    }

    /// hsd answers a wrong or missing API key with 401 and no body (bweb's
    /// `basicauth`; recorded from a live node: `Content-Length: 0`). The
    /// error says the key was refused and where to set it, for JSON-RPC and
    /// REST alike, instead of "non-JSON body".
    #[tokio::test]
    async fn a_refused_api_key_says_so() {
        let mut server = mockito::Server::new_async().await;
        let _rpc = server
            .mock("POST", "/")
            .with_status(401)
            .with_header("www-authenticate", "Basic realm=\"node\"")
            .with_body("")
            .create_async()
            .await;
        let _rest = server
            .mock("GET", "/coin/bb22/1")
            .with_status(401)
            .with_header("www-authenticate", "Basic realm=\"node\"")
            .with_body("")
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "wrong", ChainSource::LocalNode);
        for err in [
            client.get_blockchain_info().await.unwrap_err(),
            client.get_coin("bb22", 1).await.unwrap_err(),
        ] {
            assert!(matches!(err, AppError::Rpc(_)), "{err:?}");
            assert!(err.to_string().contains("refused the API key"), "{err}");
            assert!(err.to_string().contains("Settings"), "{err}");
        }
    }

    /// F7: the one reading of `getnameinfo.info.owner`, and the outpoint
    /// comparison every caller uses.
    #[test]
    fn name_owner_outpoint_reads_hash_and_a_u32_index() {
        let info = |owner: serde_json::Value| serde_json::json!({ "owner": owner });
        assert_eq!(
            name_owner_outpoint(&info(serde_json::json!({ "hash": "AB", "index": 3 }))),
            Some(("AB", 3))
        );
        for bad in [
            serde_json::json!({ "hash": "ab" }),
            serde_json::json!({ "index": 3 }),
            serde_json::json!({ "hash": "ab", "index": 4_294_967_296u64 }),
            serde_json::json!({ "hash": "ab", "index": -1 }),
            serde_json::json!(null),
        ] {
            assert_eq!(name_owner_outpoint(&info(bad.clone())), None, "{bad}");
        }
        assert_eq!(name_owner_outpoint(&serde_json::json!({})), None);
        assert!(same_outpoint(("AB", 1), ("ab", 1)));
        assert!(!same_outpoint(("ab", 1), ("ab", 2)));
        assert!(!same_outpoint(("ab", 1), ("ac", 1)));
    }

    #[tokio::test]
    async fn get_coin_404_is_none() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("GET", "/coin/bb22/1")
            .with_status(404)
            // hsd answers a missing coin with `res.json(404)`: no body.
            .with_body("")
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "k", ChainSource::LocalNode);
        assert!(client.get_coin("bb22", 1).await.unwrap().is_none());
    }

    /// A 404 with a body is not hsd's "no such coin" (hsd sends none): a
    /// proxy's error page or an unknown route says nothing about the coin,
    /// and reading it as "spent" would mark listings sold and purchases lost.
    #[tokio::test]
    async fn get_coin_404_with_a_body_is_an_error_not_spent() {
        for body in [
            r#"{"error":{"message":"Not found."}}"#,
            "<html>404 Not Found</html>",
        ] {
            let mut server = mockito::Server::new_async().await;
            let _m = server
                .mock("GET", "/coin/bb22/1")
                .with_status(404)
                .with_body(body)
                .create_async()
                .await;
            let client = NodeRpcClient::new(&server.url(), "k", ChainSource::LocalNode);
            assert!(client.get_coin("bb22", 1).await.is_err(), "{body}");
        }
    }

    /// The same for a transaction: only hsd's empty 404 means "unknown".
    #[tokio::test]
    async fn tx_by_hash_404_with_a_body_is_an_error_not_unknown() {
        for body in [
            r#"{"error":{"message":"Not found."}}"#,
            "<html>404 Not Found</html>",
        ] {
            let mut server = mockito::Server::new_async().await;
            let _m = server
                .mock("GET", "/tx/unknown")
                .with_status(404)
                .with_body(body)
                .create_async()
                .await;
            let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
            assert!(client.get_tx_by_hash("unknown").await.is_err(), "{body}");
        }
    }

    #[tokio::test]
    async fn get_coin_errors_on_non_success_and_non_json() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("GET", "/coin/cc33/0")
            .with_status(500)
            .with_body(r#"{"error":{"message":"boom"}}"#)
            .create_async()
            .await;
        let _n = server
            .mock("GET", "/coin/dd44/0")
            .with_body("<<garbage>>")
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "k", ChainSource::LocalNode);
        match client.get_coin("cc33", 0).await.unwrap_err() {
            AppError::Rpc(msg) => assert!(msg.contains("boom")),
            other => panic!("expected Rpc, got {other:?}"),
        }
        match client.get_coin("dd44", 0).await.unwrap_err() {
            AppError::Rpc(msg) => assert!(msg.contains("non-JSON")),
            other => panic!("expected Rpc, got {other:?}"),
        }
    }

    #[test]
    fn blockchain_info_without_mediantime_is_none() {
        let info: BlockchainInfo = serde_json::from_str(r#"{"blocks":10}"#).unwrap();
        assert_eq!(info.mediantime, None);
        let info: BlockchainInfo =
            serde_json::from_str(r#"{"blocks":10,"mediantime":1700000000}"#).unwrap();
        assert_eq!(info.mediantime, Some(1_700_000_000));
    }

    // --- get_txs_by_address extra branches: result-wrapper acceptance ---

    #[tokio::test]
    async fn txs_by_address_accepts_result_wrapper() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("GET", "/tx/address/hs1qwrap")
            .with_body(r#"{"result":[{"hash":"aa"}]}"#)
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let txs = client.get_txs_by_address("hs1qwrap").await.unwrap();
        assert_eq!(txs.len(), 1);
        assert_eq!(txs[0]["hash"], "aa");
    }

    #[tokio::test]
    async fn txs_by_address_rejects_non_array_body() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("GET", "/tx/address/hs1qbad")
            .with_body(r#"{"unexpected":"shape"}"#)
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let err = client.get_txs_by_address("hs1qbad").await.unwrap_err();
        match err {
            AppError::Rpc(msg) => assert!(msg.contains("non-array")),
            other => panic!("expected Rpc, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn txs_by_address_rejects_bare_scalar_body() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("GET", "/tx/address/hs1qscalar")
            .with_body("42")
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let err = client.get_txs_by_address("hs1qscalar").await.unwrap_err();
        match err {
            AppError::Rpc(msg) => assert!(msg.contains("non-array")),
            other => panic!("expected Rpc, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn txs_by_address_errors_on_non_json_body() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("GET", "/tx/address/hs1qgarbage")
            .with_body("<<not json>>")
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let err = client.get_txs_by_address("hs1qgarbage").await.unwrap_err();
        match err {
            AppError::Rpc(msg) => assert!(msg.contains("non-JSON")),
            other => panic!("expected Rpc, got {other:?}"),
        }
    }

    // --- get_tx_by_hash extra branches: result wrapper + bare object ---

    #[tokio::test]
    async fn tx_by_hash_accepts_result_wrapper() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("GET", "/tx/wrapped")
            .with_body(r#"{"result":{"hash":"wr","confirmations":1}}"#)
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let v = client.get_tx_by_hash("wrapped").await.unwrap();
        assert_eq!(v["hash"], "wr");
    }

    /// hsd answers `GET /tx/:hash` with the transaction object (200) or an
    /// empty 404 (`lib/node/http.js`), never a 200 null: anything but an
    /// object at 200 is not hsd's answer, and must not read as "unknown",
    /// which the purchase job counts toward losing a purchase.
    #[tokio::test]
    async fn tx_by_hash_200_without_a_tx_object_is_an_error_not_unknown() {
        for body in ["null", r#"{"result":null}"#, "42", "[]"] {
            let mut server = mockito::Server::new_async().await;
            let _m = server
                .mock("GET", "/tx/odd")
                .with_body(body)
                .create_async()
                .await;
            let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
            assert!(client.get_tx_by_hash("odd").await.is_err(), "{body}");
        }
    }

    /// The same for a coin: hsd sends the coin or an empty 404, never a 200
    /// null, and "spent" would mark listings sold and purchases lost.
    #[tokio::test]
    async fn get_coin_200_null_is_an_error_not_spent() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("GET", "/coin/bb22/1")
            .with_body("null")
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "k", ChainSource::LocalNode);
        assert!(client.get_coin("bb22", 1).await.is_err());
    }

    #[tokio::test]
    async fn tx_by_hash_errors_on_non_json_body() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("GET", "/tx/badbody")
            .with_body("<<bad>>")
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let err = client.get_tx_by_hash("badbody").await.unwrap_err();
        match err {
            AppError::Rpc(msg) => assert!(msg.contains("non-JSON")),
            other => panic!("expected Rpc, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn tx_by_hash_surfaces_non_index_errors_verbatim() {
        // Non-index-related error message must NOT be rewritten as
        // "tx index not enabled".
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("GET", "/tx/errcase")
            .with_status(500)
            .with_body(r#"{"error":{"message":"internal explosion"}}"#)
            .create_async()
            .await;
        let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
        let err = client.get_tx_by_hash("errcase").await.unwrap_err();
        match err {
            AppError::Rpc(msg) => {
                assert!(msg.contains("internal explosion"));
                assert!(!msg.contains("tx index not enabled"));
            }
            other => panic!("expected Rpc, got {other:?}"),
        }
    }
}

/// When the RPC error envelope has `code: null`, the `unwrap_or_default()`
/// fallback should produce an empty suffix (no "(code …)" fragment).
#[tokio::test]
async fn call_rpc_error_without_code_omits_code_suffix() {
    let mut server = mockito::Server::new_async().await;
    let _m = server
        .mock("POST", "/")
        .with_body(r#"{"result":null,"error":{"message":"just a message","code":null},"id":1}"#)
        .create_async()
        .await;
    let client = NodeRpcClient::new(&server.url(), "", ChainSource::LocalNode);
    let err = client.get_info().await.unwrap_err();
    match err {
        AppError::Rpc(msg) => {
            assert!(msg.contains("just a message"), "got: {msg}");
            // No "(code ...)" fragment because code was null.
            assert!(
                !msg.contains("(code"),
                "code suffix should be absent: {msg}"
            );
        }
        other => panic!("expected Rpc, got {other:?}"),
    }
}
