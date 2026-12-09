//! `MockNodeRpc` — a test double for the `NodeRpc` trait that returns
//! pre-canned responses. Used to test RPC-consuming command logic without
//! needing a live hsd node.
//!
//! Each field is a boxed factory closure `Box<dyn Fn() -> Result<T, AppError>>`
//! so each call constructs a fresh result. We use closures because `AppError`
//! isn't `Clone` (its `#[from]` variants wrap non-Clone error types like
//! `rusqlite::Error` and `reqwest::Error`).
//!
//! Each test builds a mock, overrides the specific fields it needs, then
//! passes the mock to the command's `_with_client` inner function.
//! This unlocks coverage of error branches, soft-degrade paths, and
//! phase-dependent logic that were previously untestable without a node.

use async_trait::async_trait;
use std::sync::Mutex;

use crate::error::AppError;
use crate::noncustodial::node_rpc::NodeRpc;
use crate::noncustodial::rpc::{BlockchainInfo, ChainSource, NodeCoin};

/// Boxed factory closure. Constructed once at mock-build time, called once
/// per invocation. `Send + Sync` so the mock can be shared across tasks.
type ResponseFn<T> = Box<dyn Fn() -> Result<T, AppError> + Send + Sync>;
/// [`ResponseFn`] for a method whose reply depends on its two arguments.
type ResponseFn2<A, B, T> = Box<dyn Fn(A, B) -> Result<T, AppError> + Send + Sync>;
/// [`ResponseFn`] for a method whose reply depends on its one argument.
type ResponseFn1<A, T> = Box<dyn Fn(A) -> Result<T, AppError> + Send + Sync>;

/// One recorded invocation of a [`MockNodeRpc`] method, capturing the method
/// name and its salient argument(s). Lets a test assert not just that the code
/// under test got the response it needed, but that it asked the node the RIGHT
/// question (correct name / address / txid / height). Previously every trait
/// method discarded its arguments (`_name`, `_address`, …), so a bug that
/// queried the wrong name but happened to receive a matching canned response
/// would pass silently.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RpcCall {
    BlockchainInfo,
    Info,
    NodeStatus,
    NameInfo(String),
    NameByHash(String),
    NameResource(String),
    CoinsByAddress(String),
    TxOut(String, u32),
    GetCoin(String, u32),
    TxsByAddress(String),
    RawTransaction(String),
    TxByHash(String),
    MempoolEntry(String),
    BlockHash(i64),
    Block(String),
    GenerateToAddress(u32, String),
    Stop,
    SendRawTransaction(String),
    EstimateSmartFee(u32),
}

/// A test double for `NodeRpc` that returns pre-canned responses.
///
/// Every method starts out returning `AppError::Rpc("not configured")`. Tests
/// override the ones they exercise by calling `.with_*(...)` methods before
/// passing the mock to the function under test.
pub struct MockNodeRpc {
    pub source: ChainSource,
    pub node_url: String,
    blockchain_info: ResponseFn<BlockchainInfo>,
    info: ResponseFn<serde_json::Value>,
    node_status: ResponseFn<serde_json::Value>,
    name_info: ResponseFn<serde_json::Value>,
    name_by_hash: ResponseFn<Option<String>>,
    name_resource: ResponseFn<serde_json::Value>,
    coins_by_address: ResponseFn<Vec<NodeCoin>>,
    tx_out: ResponseFn<Option<serde_json::Value>>,
    get_coin: ResponseFn2<String, u32, Option<NodeCoin>>,
    txs_by_address: ResponseFn1<String, Vec<serde_json::Value>>,
    raw_transaction: ResponseFn<serde_json::Value>,
    tx_by_hash: ResponseFn1<String, serde_json::Value>,
    mempool_entry: ResponseFn1<String, serde_json::Value>,
    block_hash: ResponseFn1<i64, String>,
    block: ResponseFn1<String, serde_json::Value>,
    generate_to_address: ResponseFn<serde_json::Value>,
    stop: ResponseFn<()>,
    send_raw_transaction: ResponseFn<String>,
    /// When set, answers `sendrawtransaction` per raw hex instead of
    /// `send_raw_transaction`.
    send_raw_transaction_by_hex: Option<ResponseFn1<String, String>>,
    /// When set, answers `getrawtransaction` per txid instead of
    /// `raw_transaction`.
    raw_transaction_by_txid: Option<ResponseFn1<String, serde_json::Value>>,
    estimate_smart_fee: ResponseFn<u64>,
    /// Ordered log of every trait-method call this mock has seen, with the
    /// caller's arguments captured. Interior mutability so the log can be
    /// updated through `&self` (the trait methods all take `&self`).
    calls: Mutex<Vec<RpcCall>>,
    /// Light mode's wallet, when this mock stands for a light-mode client.
    pub light: Option<std::sync::Arc<LightWalletMock>>,
}

/// A light wallet on an SPV node: the addresses it follows, the rereads it
/// was asked for and its height (`None`: it does not answer).
#[derive(Default)]
pub struct LightWalletMock {
    pub watched: Mutex<Vec<String>>,
    pub rereads: Mutex<Vec<u32>>,
    pub height: Mutex<Option<i64>>,
    /// Every import fails, as a node that does not answer.
    pub refuse_watch: std::sync::atomic::AtomicBool,
    /// Every reread fails.
    pub refuse_reread: std::sync::atomic::AtomicBool,
}

impl LightWalletMock {
    pub fn watching(addresses: &[&str]) -> std::sync::Arc<Self> {
        let m = Self::default();
        *m.watched.lock().unwrap() = addresses.iter().map(|a| a.to_string()).collect();
        std::sync::Arc::new(m)
    }
    pub fn rereads(&self) -> Vec<u32> {
        self.rereads.lock().unwrap().clone()
    }
    pub fn watched(&self) -> Vec<String> {
        self.watched.lock().unwrap().clone()
    }
}

/// hsd's `GET /` reply in its real shape (`lib/node/http.js`), trimmed to
/// the chain part, reporting `--index-tx` and `--index-address` as given.
pub fn node_status_with_indexes(tx: bool, address: bool) -> serde_json::Value {
    serde_json::json!({
        "version": "8.0.0",
        "network": "regtest",
        "chain": {
            "height": 100,
            "progress": 1,
            "indexers": { "indexTX": tx, "indexAddress": address },
            "options": { "spv": false, "prune": false }
        }
    })
}

/// hsd's `GET /` reply before v7.0.0, which added `chain.indexers` (hsd
/// CHANGELOG, v7.0.0, Node HTTP API): the chain part as hsd 6.x sends it, with
/// no word on its indexes whatever flags it was started with.
pub fn node_status_before_hsd_7() -> serde_json::Value {
    serde_json::json!({
        "version": "6.1.1",
        "network": "regtest",
        "chain": {
            "height": 100,
            "tip": "0000000000000000000000000000000000000000000000000000000000000000",
            "treeRoot": "0000000000000000000000000000000000000000000000000000000000000000",
            "progress": 1,
            "state": { "tx": 101, "coin": 101, "value": 0, "burned": 0 }
        }
    })
}

/// A mockito node's `GET /` ([`node_status_with_indexes`]): the route every
/// command that reads address-indexed routes asks first. Keep the returned
/// mock alive for the test (dropping it removes it).
pub async fn mock_node_indexes(
    server: &mut mockito::ServerGuard,
    tx: bool,
    address: bool,
) -> mockito::Mock {
    server
        .mock("GET", "/")
        .with_body(node_status_with_indexes(tx, address).to_string())
        .create_async()
        .await
}

fn err<T>(msg: &'static str) -> ResponseFn<T> {
    Box::new(move || Err(AppError::Rpc(msg.to_string())))
}

impl MockNodeRpc {
    /// Create a new mock with all methods returning `AppError::Rpc("not configured")`.
    pub fn new() -> Self {
        Self {
            source: ChainSource::LocalNode,
            node_url: "http://127.0.0.1:12037".to_string(),
            blockchain_info: err("not configured"),
            info: err("not configured"),
            node_status: err("not configured"),
            name_info: err("not configured"),
            name_by_hash: err("not configured"),
            name_resource: err("not configured"),
            coins_by_address: err("not configured"),
            tx_out: err("not configured"),
            get_coin: Box::new(|_, _| Err(AppError::Rpc("not configured".to_string()))),
            txs_by_address: Box::new(|_| Err(AppError::Rpc("not configured".to_string()))),
            raw_transaction: err("not configured"),
            tx_by_hash: Box::new(|_| Err(AppError::Rpc("not configured".to_string()))),
            mempool_entry: Box::new(|_| Err(AppError::Rpc("not configured".to_string()))),
            block_hash: Box::new(|_| Err(AppError::Rpc("not configured".to_string()))),
            block: Box::new(|_| Err(AppError::Rpc("not configured".to_string()))),
            generate_to_address: err("not configured"),
            stop: Box::new(|| Ok(())),
            send_raw_transaction: err("not configured"),
            send_raw_transaction_by_hex: None,
            raw_transaction_by_txid: None,
            estimate_smart_fee: err("not configured"),
            calls: Mutex::new(Vec::new()),
            light: None,
        }
    }

    /// A light-mode client (its own SPV node on this machine) over `wallet`.
    pub fn with_light_wallet(mut self, wallet: std::sync::Arc<LightWalletMock>) -> Self {
        self.source = ChainSource::SpvNode;
        self.light = Some(wallet);
        self
    }

    // ----- builder helpers for the common overrides ----------------------

    pub fn with_blockchain_info(mut self, info: BlockchainInfo) -> Self {
        self.blockchain_info = Box::new(move || Ok(info.clone()));
        self
    }
    pub fn with_blockchain_info_err(mut self, msg: &'static str) -> Self {
        self.blockchain_info = Box::new(move || Err(AppError::Rpc(msg.to_string())));
        self
    }

    /// hsd's `GET /` reply (the node's status, its indexes among others).
    pub fn with_node_status(mut self, v: serde_json::Value) -> Self {
        self.node_status = Box::new(move || Ok(v.clone()));
        self
    }
    pub fn with_node_status_err(mut self, msg: &'static str) -> Self {
        self.node_status = Box::new(move || Err(AppError::Rpc(msg.to_string())));
        self
    }

    pub fn with_name_info(mut self, v: serde_json::Value) -> Self {
        self.name_info = Box::new(move || Ok(v.clone()));
        self
    }
    pub fn with_name_info_err(mut self, msg: &'static str) -> Self {
        self.name_info = Box::new(move || Err(AppError::Rpc(msg.to_string())));
        self
    }

    pub fn with_name_resource(mut self, v: serde_json::Value) -> Self {
        self.name_resource = Box::new(move || Ok(v.clone()));
        self
    }
    pub fn with_name_resource_err(mut self, msg: &'static str) -> Self {
        self.name_resource = Box::new(move || Err(AppError::Rpc(msg.to_string())));
        self
    }

    pub fn with_tx_by_hash(mut self, v: serde_json::Value) -> Self {
        self.tx_by_hash = Box::new(move |_| Ok(v.clone()));
        self
    }
    /// `GET /tx/:hash` answered per txid by `f` (`Value::Null`: hsd's
    /// not-found).
    pub fn with_tx_by_hash_fn(
        mut self,
        f: impl Fn(String) -> Result<serde_json::Value, AppError> + Send + Sync + 'static,
    ) -> Self {
        self.tx_by_hash = Box::new(f);
        self
    }
    pub fn with_tx_by_hash_err(mut self, msg: &'static str) -> Self {
        self.tx_by_hash = Box::new(move |_| Err(AppError::Rpc(msg.to_string())));
        self
    }

    /// `estimatesmartfee` as `NodeRpcClient::estimate_smart_fee` returns it:
    /// doos per vbyte.
    pub fn with_estimate_smart_fee(mut self, rate: u64) -> Self {
        self.estimate_smart_fee = Box::new(move || Ok(rate));
        self
    }

    /// `getmempoolentry` answered per txid by `f`.
    pub fn with_mempool_entry_fn(
        mut self,
        f: impl Fn(String) -> Result<serde_json::Value, AppError> + Send + Sync + 'static,
    ) -> Self {
        self.mempool_entry = Box::new(f);
        self
    }

    /// `getmempoolentry` answered with `v` for every txid.
    pub fn with_mempool_entry(self, v: serde_json::Value) -> Self {
        self.with_mempool_entry_fn(move |_| Ok(v.clone()))
    }

    /// hsd's own `getmempoolentry` answer for a transaction it does not hold:
    /// `Transaction not in mempool.`, code -1, as `call` returns it.
    pub fn with_mempool_entry_not_in_mempool(self) -> Self {
        self.with_mempool_entry_fn(|_| {
            Err(AppError::NodeRefused {
                message: "Transaction not in mempool.".to_string(),
                code: -1,
            })
        })
    }

    pub fn with_block_hash(mut self, hash: String) -> Self {
        self.block_hash = Box::new(move |_| Ok(hash.clone()));
        self
    }
    /// `getblockhash` answered per height by `f`.
    pub fn with_block_hash_fn(
        mut self,
        f: impl Fn(i64) -> Result<String, AppError> + Send + Sync + 'static,
    ) -> Self {
        self.block_hash = Box::new(f);
        self
    }
    pub fn with_block_hash_err(mut self, msg: &'static str) -> Self {
        self.block_hash = Box::new(move |_| Err(AppError::Rpc(msg.to_string())));
        self
    }

    pub fn with_block(mut self, v: serde_json::Value) -> Self {
        self.block = Box::new(move |_| Ok(v.clone()));
        self
    }
    /// `getblock` answered per block hash by `f`.
    pub fn with_block_fn(
        mut self,
        f: impl Fn(String) -> Result<serde_json::Value, AppError> + Send + Sync + 'static,
    ) -> Self {
        self.block = Box::new(f);
        self
    }
    pub fn with_block_err(mut self, msg: &'static str) -> Self {
        self.block = Box::new(move |_| Err(AppError::Rpc(msg.to_string())));
        self
    }

    pub fn with_source(mut self, source: ChainSource) -> Self {
        self.source = source;
        self
    }

    pub fn with_name_by_hash(mut self, v: Option<String>) -> Self {
        self.name_by_hash = Box::new(move || Ok(v.clone()));
        self
    }

    pub fn with_name_by_hash_err(mut self, msg: &'static str) -> Self {
        self.name_by_hash = Box::new(move || Err(AppError::Rpc(msg.to_string())));
        self
    }

    pub fn with_coins_by_address(mut self, coins: Vec<NodeCoin>) -> Self {
        self.coins_by_address = Box::new(move || Ok(coins.clone()));
        self
    }

    pub fn with_coins_by_address_err(mut self, msg: &'static str) -> Self {
        self.coins_by_address = Box::new(move || Err(AppError::Rpc(msg.to_string())));
        self
    }

    /// `getcoinsbyaddress` fails in transport (`AppError::Http`), as when no
    /// node listens. The error is a real `reqwest::Error` from a request that
    /// could not be built, so nothing touches the network.
    pub fn with_coins_by_address_http_err(mut self) -> Self {
        self.coins_by_address = Box::new(|| {
            Err(AppError::Http(
                // Through `client_builder`, which installs the rustls
                // provider: nextest runs this test in a process of its own.
                crate::http::client_builder()
                    .build()
                    .unwrap()
                    .get("not a url")
                    .build()
                    .unwrap_err(),
            ))
        });
        self
    }

    pub fn with_get_coin(
        mut self,
        f: impl Fn(&str, u32) -> Result<Option<NodeCoin>, AppError> + Send + Sync + 'static,
    ) -> Self {
        self.get_coin = Box::new(move |txid, index| f(&txid, index));
        self
    }

    pub fn with_tx_out(mut self, v: Option<serde_json::Value>) -> Self {
        self.tx_out = Box::new(move || Ok(v.clone()));
        self
    }

    pub fn with_tx_out_err(mut self, msg: &'static str) -> Self {
        self.tx_out = Box::new(move || Err(AppError::Rpc(msg.to_string())));
        self
    }

    pub fn with_txs_by_address(mut self, txs: Vec<serde_json::Value>) -> Self {
        self.txs_by_address = Box::new(move |_| Ok(txs.clone()));
        self
    }
    /// `GET /tx/address/:address` answered per address by `f`.
    pub fn with_txs_by_address_fn(
        mut self,
        f: impl Fn(String) -> Result<Vec<serde_json::Value>, AppError> + Send + Sync + 'static,
    ) -> Self {
        self.txs_by_address = Box::new(f);
        self
    }

    pub fn with_txs_by_address_err(mut self, msg: &'static str) -> Self {
        self.txs_by_address = Box::new(move |_| Err(AppError::Rpc(msg.to_string())));
        self
    }

    /// `getrawtransaction` answered per txid by `f`.
    pub fn with_raw_transaction_by_txid(
        mut self,
        f: impl Fn(String) -> Result<serde_json::Value, AppError> + Send + Sync + 'static,
    ) -> Self {
        self.raw_transaction_by_txid = Some(Box::new(f));
        self
    }

    pub fn with_raw_transaction(mut self, v: serde_json::Value) -> Self {
        self.raw_transaction = Box::new(move || Ok(v.clone()));
        self
    }

    pub fn with_raw_transaction_err(mut self, msg: &'static str) -> Self {
        self.raw_transaction = Box::new(move || Err(AppError::Rpc(msg.to_string())));
        self
    }

    /// `getrawtransaction` answered by `f`, called once per look-up: a test
    /// whose answer changes between look-ups keeps its own count.
    pub fn with_raw_transaction_fn(
        mut self,
        f: impl Fn() -> Result<serde_json::Value, AppError> + Send + Sync + 'static,
    ) -> Self {
        self.raw_transaction = Box::new(f);
        self
    }

    /// hsd's own `getrawtransaction` answer for a transaction it does not
    /// find: `Transaction not found.`, code -1, as `call` returns it.
    pub fn with_raw_transaction_not_found(mut self) -> Self {
        self.raw_transaction = Box::new(|| {
            Err(AppError::NodeRefused {
                message: "Transaction not found.".to_string(),
                code: -1,
            })
        });
        self
    }

    /// `sendrawtransaction` answered per raw hex by `f`.
    pub fn with_send_raw_transaction_fn(
        mut self,
        f: impl Fn(String) -> Result<String, AppError> + Send + Sync + 'static,
    ) -> Self {
        self.send_raw_transaction_by_hex = Some(Box::new(f));
        self
    }

    pub fn with_send_raw_transaction(mut self, txid: String) -> Self {
        self.send_raw_transaction = Box::new(move || Ok(txid.clone()));
        self
    }

    /// A node failure that is not hsd's answer (`AppError::Rpc`): a proxy's
    /// page, a malformed envelope, an envelope without a result.
    pub fn with_send_raw_transaction_rpc_err(mut self, msg: &'static str) -> Self {
        self.send_raw_transaction = Box::new(move || Err(AppError::Rpc(msg.to_string())));
        self
    }

    /// hsd's own JSON-RPC error to the broadcast, as `call` returns it.
    pub fn with_send_raw_transaction_refused(mut self, message: &'static str, code: i64) -> Self {
        self.send_raw_transaction = Box::new(move || {
            Err(AppError::NodeRefused {
                message: message.to_string(),
                code,
            })
        });
        self
    }

    /// Simulate a transport-level error (non-Rpc variant) for broadcast.
    pub fn with_send_raw_transaction_transport_err(mut self, msg: &'static str) -> Self {
        // Use `Lock` as a stand-in for any non-Rpc error variant (reqwest::Error
        // can't be constructed in tests). The broadcast classifier only checks
        // `matches!(e, AppError::Rpc(_))` — anything else is transport.
        self.send_raw_transaction = Box::new(move || Err(AppError::Lock(msg.to_string())));
        self
    }

    // ----- call-log accessors --------------------------------------------
    //
    // Tests use these to assert the code under test invoked the right method
    // with the right arguments — not just that it consumed some response.

    /// Snapshot of every recorded call, in invocation order.
    pub fn calls(&self) -> Vec<RpcCall> {
        self.calls.lock().expect("mock call log").clone()
    }

    /// Number of calls recorded so far. Convenience for `assert_eq!` on totals.
    pub fn call_count(&self) -> usize {
        self.calls.lock().expect("mock call log").len()
    }

    /// Every recorded call that matches `pred`. Preserves invocation order.
    pub fn calls_matching<F>(&self, mut pred: F) -> Vec<RpcCall>
    where
        F: FnMut(&RpcCall) -> bool,
    {
        self.calls
            .lock()
            .expect("mock call log")
            .iter()
            .filter(|c| pred(c))
            .cloned()
            .collect()
    }

    /// Number of times `pred` matches a recorded call.
    pub fn count_matching<F>(&self, pred: F) -> usize
    where
        F: FnMut(&RpcCall) -> bool,
    {
        self.calls_matching(pred).len()
    }

    /// Record one call. Internal helper used by the trait impl below.
    fn record(&self, call: RpcCall) {
        self.calls.lock().expect("mock call log").push(call);
    }
}

impl Default for MockNodeRpc {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeRpc for MockNodeRpc {
    fn source(&self) -> ChainSource {
        self.source
    }

    fn light_wallet(&self) -> bool {
        self.light.is_some()
    }

    async fn light_wallet_exists(&self) -> Result<bool, AppError> {
        Ok(self.light.is_some())
    }

    async fn light_watch(&self, address: &str) -> Result<bool, AppError> {
        let w = self.light.as_ref().ok_or(AppError::InvalidInput(
            crate::noncustodial::node_rpc::NOT_LIGHT.into(),
        ))?;
        if w.refuse_watch.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(AppError::Rpc(
                "the light-mode wallet does not answer".into(),
            ));
        }
        let mut list = w.watched.lock().unwrap();
        if list.iter().any(|a| a == address) {
            return Ok(false);
        }
        list.push(address.to_string());
        Ok(true)
    }

    async fn light_reread(&self, height: u32) -> Result<(), AppError> {
        let w = self.light.as_ref().ok_or(AppError::InvalidInput(
            crate::noncustodial::node_rpc::NOT_LIGHT.into(),
        ))?;
        if w.refuse_reread.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(AppError::Rpc(
                "the light-mode wallet refused the rescan".into(),
            ));
        }
        w.rereads.lock().unwrap().push(height);
        Ok(())
    }

    async fn light_wallet_height(&self) -> Result<i64, AppError> {
        let w = self.light.as_ref().ok_or(AppError::InvalidInput(
            crate::noncustodial::node_rpc::NOT_LIGHT.into(),
        ))?;
        w.height
            .lock()
            .unwrap()
            .ok_or_else(|| AppError::Rpc("the light-mode wallet does not answer".into()))
    }

    fn node_url(&self) -> &str {
        &self.node_url
    }

    async fn get_blockchain_info(&self) -> Result<BlockchainInfo, AppError> {
        self.record(RpcCall::BlockchainInfo);
        (self.blockchain_info)()
    }

    async fn get_info(&self) -> Result<serde_json::Value, AppError> {
        self.record(RpcCall::Info);
        (self.info)()
    }

    async fn get_node_status(&self) -> Result<serde_json::Value, AppError> {
        self.record(RpcCall::NodeStatus);
        (self.node_status)()
    }

    async fn get_name_info(&self, name: &str) -> Result<serde_json::Value, AppError> {
        self.record(RpcCall::NameInfo(name.to_string()));
        (self.name_info)()
    }

    async fn get_name_by_hash(&self, name_hash_hex: &str) -> Result<Option<String>, AppError> {
        self.record(RpcCall::NameByHash(name_hash_hex.to_string()));
        (self.name_by_hash)()
    }

    async fn get_name_resource(&self, name: &str) -> Result<serde_json::Value, AppError> {
        self.record(RpcCall::NameResource(name.to_string()));
        (self.name_resource)()
    }

    async fn get_coins_by_address(&self, address: &str) -> Result<Vec<NodeCoin>, AppError> {
        self.record(RpcCall::CoinsByAddress(address.to_string()));
        (self.coins_by_address)()
    }

    async fn get_coin(&self, txid: &str, index: u32) -> Result<Option<NodeCoin>, AppError> {
        self.record(RpcCall::GetCoin(txid.to_string(), index));
        (self.get_coin)(txid.to_string(), index)
    }

    async fn get_tx_out(
        &self,
        txid: &str,
        index: u32,
    ) -> Result<Option<serde_json::Value>, AppError> {
        self.record(RpcCall::TxOut(txid.to_string(), index));
        (self.tx_out)()
    }

    async fn get_txs_by_address(&self, address: &str) -> Result<Vec<serde_json::Value>, AppError> {
        self.record(RpcCall::TxsByAddress(address.to_string()));
        (self.txs_by_address)(address.to_string())
    }

    async fn get_raw_transaction(&self, txid: &str) -> Result<serde_json::Value, AppError> {
        self.record(RpcCall::RawTransaction(txid.to_string()));
        if let Some(f) = &self.raw_transaction_by_txid {
            return f(txid.to_string());
        }
        (self.raw_transaction)()
    }

    async fn get_tx_by_hash(&self, txid: &str) -> Result<serde_json::Value, AppError> {
        self.record(RpcCall::TxByHash(txid.to_string()));
        (self.tx_by_hash)(txid.to_string())
    }

    async fn get_mempool_entry(&self, txid: &str) -> Result<serde_json::Value, AppError> {
        self.record(RpcCall::MempoolEntry(txid.to_string()));
        (self.mempool_entry)(txid.to_string())
    }

    async fn get_block_hash(&self, height: i64) -> Result<String, AppError> {
        self.record(RpcCall::BlockHash(height));
        (self.block_hash)(height)
    }

    async fn get_block(&self, hash: &str) -> Result<serde_json::Value, AppError> {
        self.record(RpcCall::Block(hash.to_string()));
        (self.block)(hash.to_string())
    }

    async fn generate_to_address(
        &self,
        nblocks: u32,
        address: &str,
    ) -> Result<serde_json::Value, AppError> {
        self.record(RpcCall::GenerateToAddress(nblocks, address.to_string()));
        (self.generate_to_address)()
    }

    async fn stop(&self) -> Result<(), AppError> {
        self.record(RpcCall::Stop);
        (self.stop)()
    }

    async fn send_raw_transaction(&self, raw_tx_hex: &str) -> Result<String, AppError> {
        self.record(RpcCall::SendRawTransaction(raw_tx_hex.to_string()));
        match &self.send_raw_transaction_by_hex {
            Some(f) => f(raw_tx_hex.to_string()),
            None => (self.send_raw_transaction)(),
        }
    }

    async fn estimate_smart_fee(&self, blocks: u32) -> Result<u64, AppError> {
        self.record(RpcCall::EstimateSmartFee(blocks));
        (self.estimate_smart_fee)()
    }
}
