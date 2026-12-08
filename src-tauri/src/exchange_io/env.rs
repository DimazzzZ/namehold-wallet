//! The exchange's settings and the clients built from them, for a profile.
//!
//! Settings are per network (`exchange_relay_url.<network>` …), written only
//! by `commands::exchange::exchange_update_settings` after the secure window,
//! never by the renderer's `update_setting` (they are not on
//! `RENDERER_SETTING_KEYS`). The bitcoind RPC password is a sensitive key,
//! redacted from `get_settings`.

use std::collections::HashMap;

use crate::error::AppError;
use crate::exchange_io::btc_source::{self, BtcSource};
use crate::exchange_io::meeting::MeetingPoint;
use crate::exchange_io::nostr::client::NostrClient;
use crate::exchange_io::nostr::transport::NostrMeetingPoint;
use crate::exchange_io::relay_client::{self, RelayClient};
use crate::noncustodial::exchange::policy::Policy;
use crate::noncustodial::network::Network;

pub const RELAY_KEY: &str = "exchange_relay_url";
pub const WATCHTOWER_KEY: &str = "exchange_watchtower_url";
pub const SOURCES_KEY: &str = "exchange_btc_sources";
pub const BITCOIND_AUTH_KEY: &str = "exchange_bitcoind_rpc_auth";
pub const NOSTR_KEY: &str = "exchange_nostr_relays";
/// Neither Nostr relays nor a relay are set (`src/lib/exchangeText.ts`).
pub const NO_MEETING_POINT: &str =
    "No meeting point is set. Name Nostr relays or a relay in Exchange settings to see and publish offers.";
/// The most Nostr relays one network may list.
pub const MAX_NOSTR_RELAYS: usize = 10;

/// The Nostr relays a network uses when the settings name none (spec
/// 2026-11-12 R10): relays the live check of 2026-11-12 found taking and
/// serving the exchange's events. None on regtest and simnet: a test names
/// its own.
pub fn default_nostr_relays(network: Network) -> Vec<String> {
    match network {
        Network::Main | Network::Testnet => {
            DEFAULT_NOSTR_RELAYS.iter().map(|s| s.to_string()).collect()
        }
        Network::Regtest | Network::Simnet => Vec::new(),
    }
}

pub const DEFAULT_NOSTR_RELAYS: [&str; 6] = [
    "wss://relay.primal.net",
    "wss://offchain.pub",
    "wss://relay.snort.social",
    "wss://relay.nostr.net",
    "wss://nostr.oxtr.dev",
    "wss://relay.mostro.network",
];

/// The most Bitcoin sources one network may list.
pub const MAX_SOURCES: usize = 5;

/// R17: the sentences every entry point shows (`src/lib/exchangeText.ts`).
pub const NEEDS_RECOVERY_PHRASE: &str =
    "The exchange needs a wallet whose recovery phrase is on this computer: a Ledger or watch-only wallet cannot sign a trade.";
pub const NEEDS_NODE: &str = "The exchange needs a node: an explorer cannot check a lock. A full node takes about 125 GB and a day or more to sync the first time.";
pub const NEEDS_LOCAL_NODE: &str =
    "The exchange needs a node on this computer: a remote node could show a fake lock and learn your secret. A full node takes about 125 GB and a day or more to sync the first time.";
pub const NEEDS_SENDING_NODE: &str =
    "The exchange needs Namehold's local node, or your own hsd on this computer, able to send.";

/// Light mode (spec 2026-12-08 R1, R2): off unless the user turned it on;
/// on, the light wallet must have read the chain and the node be synced.
pub const NEEDS_LIGHT_SETTING: &str =
    "In light mode the exchange is off: it needs the setting \"Exchange in light mode (experimental)\", which this version does not offer on a screen yet.";
pub const NEEDS_LIGHT_FIRST_SYNC: &str =
    "Light mode has not read the chain for this wallet yet: Sync once, and the exchange opens when that reading is done.";
pub const NEEDS_LIGHT_WALLET_BEHIND: &str =
    "Light mode is still reading the chain: the exchange opens once the node and this wallet have caught up.";
pub const NEEDS_LIGHT_NODE_SYNCED: &str =
    "The exchange waits until the light-mode node answers and is synced.";
/// R2, R5, R7: the explorer stands beside the light-mode node (ADR-0007).
pub const NEEDS_LIGHT_NO_EXPLORER: &str =
    "The exchange in light mode needs an explorer to confirm the seller's lock, and this network has none.";
pub const NEEDS_LIGHT_EXPLORER_SILENT: &str =
    "The exchange in light mode waits until the explorer answers: it confirms the seller's lock before a reveal.";
pub const NEEDS_LIGHT_LOCK_NOT_WATCHED: &str =
    "Light mode could not add this trade's lock to the wallet's watch list yet: try again in a moment.";
/// The line a light-mode Buyer's step shows while the explorer does not
/// name the node's block for the Seller's lock (R7).
pub const EXPLORER_NOT_CONFIRMING: &str =
    "HNS: the explorer does not confirm the seller's lock yet; it is asked again on every sync";

/// Why the exchange is refused for this profile and node, or `None`.
/// `source` is the effective one (`rpc::send_source`): a "local" source
/// whose URL is not this machine is a remote node.
pub fn refusal(
    profile_kind: &str,
    source: crate::noncustodial::rpc::ChainSource,
    can_send: bool,
) -> Option<&'static str> {
    use crate::noncustodial::rpc::ChainSource;
    if profile_kind != "mnemonic_hot" {
        return Some(NEEDS_RECOVERY_PHRASE);
    }
    if source == ChainSource::Explorer {
        return Some(NEEDS_NODE);
    }
    // Review M3: the Buyer reveals on the word of the node it reads, so that
    // node must be its own.
    if source == ChainSource::RemoteNode {
        return Some(NEEDS_LOCAL_NODE);
    }
    if !can_send {
        return Some(NEEDS_SENDING_NODE);
    }
    None
}

/// [`refusal`] for a node and the settings: the one rule the commands and
/// the sync step apply (SECURITY.md "The HNS node must be local").
///
/// Light mode (this app's own SPV node with the profile's light wallet) is
/// refused unless the user turned the exchange in light mode on; its
/// readiness is [`crate::exchange_io::light::ready`], which needs the node.
/// An SPV node on another machine has no light wallet of this app's and is
/// refused as a remote node.
pub fn node_refusal(
    profile_kind: &str,
    node: &dyn crate::noncustodial::node_rpc::NodeRpc,
    settings: &HashMap<String, String>,
) -> Option<&'static str> {
    use crate::noncustodial::rpc::{self, ChainSource};
    let source = rpc::send_source(node.source(), node.node_url());
    if source == ChainSource::SpvNode {
        if !node.light_wallet() {
            return refusal(profile_kind, ChainSource::RemoteNode, false);
        }
        if let Some(r) = refusal(profile_kind, ChainSource::LocalNode, true) {
            return Some(r);
        }
        if !crate::exchange_io::light::setting_on(settings) {
            return Some(NEEDS_LIGHT_SETTING);
        }
        return None;
    }
    let can_send = crate::providers::WriteCapability::evaluate(
        true,
        source,
        rpc::remote_broadcast_allowed(settings),
    )
    .broadcaster_available;
    refusal(profile_kind, source, can_send)
}

/// The node the exchange may use for `profile_id` now: the node rule
/// ([`node_refusal`]), then light mode's readiness
/// ([`crate::exchange_io::light::ready`]). The commands that trade and the
/// sync step both ask this.
pub async fn step_node(
    profile_kind: &str,
    node: &dyn crate::noncustodial::node_rpc::NodeRpc,
    settings: &HashMap<String, String>,
    profile_id: &str,
    network: Network,
    now: u64,
) -> Result<(), &'static str> {
    if let Some(why) = node_refusal(profile_kind, node, settings) {
        return Err(why);
    }
    match crate::exchange_io::light::ready(node, settings, profile_id, network, now).await {
        Some(why) => Err(why),
        None => Ok(()),
    }
}

pub fn key(base: &str, network: Network) -> String {
    format!("{base}.{}", network.as_str())
}

/// The sensitive keys of every network (for `security::is_sensitive_key`).
pub fn is_sensitive(key: &str) -> bool {
    key.strip_prefix(BITCOIND_AUTH_KEY)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub relay_url: String,
    pub watchtower_url: String,
    pub btc_sources: Vec<String>,
    pub bitcoind_auth: Option<String>,
    /// As the settings hold it: empty means the network's defaults
    /// ([`Config::nostr`]).
    pub nostr_relays: Vec<String>,
}

impl Config {
    /// The Nostr relays in use: the ones set, or the network's defaults.
    pub fn nostr(&self, network: Network) -> Vec<String> {
        if self.nostr_relays.is_empty() {
            default_nostr_relays(network)
        } else {
            self.nostr_relays.clone()
        }
    }
}

pub fn config(settings: &HashMap<String, String>, network: Network) -> Config {
    let get = |b: &str| {
        // A setting never written is empty, and empty means the default.
        settings
            .get(&key(b, network))
            .map(|s| s.trim().to_owned())
            .unwrap_or_default()
    };
    let sources = get(SOURCES_KEY);
    let btc_sources = if sources.is_empty() {
        btc_source::default_sources(network)
    } else {
        sources
            .split(['\n', ','])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    };
    let relay = get(RELAY_KEY);
    Config {
        relay_url: if relay.is_empty() {
            // No public relay is known for every network: then none is set.
            relay_client::default_relay(network)
                .unwrap_or("")
                .to_owned()
        } else {
            relay
        },
        watchtower_url: get(WATCHTOWER_KEY),
        btc_sources,
        bitcoind_auth: Some(get(BITCOIND_AUTH_KEY)).filter(|s| !s.is_empty()),
        nostr_relays: get(NOSTR_KEY)
            .split(['\n', ','])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect(),
    }
}

fn check_url(what: &str, v: &str) -> Result<(), AppError> {
    if !v.chars().all(|c| c.is_ascii_graphic()) {
        return Err(AppError::InvalidInput(format!(
            "the {what} must be plain ASCII with no spaces"
        )));
    }
    let u = url::Url::parse(v)
        .map_err(|e| AppError::InvalidInput(format!("the {what} is not a URL: {e}")))?;
    if !u.username().is_empty() || u.password().is_some() {
        return Err(AppError::InvalidInput(format!(
            "the {what} must not carry a user name or password"
        )));
    }
    btc_source::check_transport(&u).map_err(|_| {
        AppError::InvalidInput(format!("the {what} must be https, or http to this machine"))
    })
}

/// Validate what the user typed; returns it normalized (trimmed). An empty
/// source list means the network's defaults; a list that is given must
/// hold the policy's number of sources (`btc_observe::enough_sources`).
pub fn validate(
    network: Network,
    relay: &str,
    watchtower: &str,
    sources: &[String],
    auth: Option<&str>,
) -> Result<Config, AppError> {
    let relay = relay.trim();
    let watchtower = watchtower.trim();
    if !relay.is_empty() {
        check_url("relay URL", relay)?;
    }
    if !watchtower.is_empty() {
        check_url("watchtower URL", watchtower)?;
    }
    let sources: Vec<String> = sources
        .iter()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    if sources.len() > MAX_SOURCES {
        return Err(AppError::InvalidInput(format!(
            "at most {MAX_SOURCES} Bitcoin sources"
        )));
    }
    if !sources.is_empty() {
        crate::exchange_io::btc_observe::enough_sources(network, sources.len())?;
    }
    for s in &sources {
        check_url("Bitcoin source", s.strip_prefix("bitcoind+").unwrap_or(s))?;
    }
    let auth = match auth.map(str::trim) {
        None => None,
        Some("") => Some(String::new()),
        Some(a) => {
            if !a.chars().all(|c| c.is_ascii_graphic()) || !a.contains(':') {
                return Err(AppError::InvalidInput(
                    "the bitcoind RPC login must be user:password, plain ASCII".into(),
                ));
            }
            Some(a.to_owned())
        }
    };
    Ok(Config {
        relay_url: relay.to_owned(),
        watchtower_url: watchtower.to_owned(),
        btc_sources: sources,
        bitcoind_auth: auth,
        nostr_relays: Vec::new(),
    })
}

/// A Nostr relay URL (R9): `wss://`, or `ws://` to this machine; plain
/// ASCII; no user name or password, so the secure window names the host.
fn check_nostr_url(v: &str) -> Result<(), AppError> {
    let bad = |why: &str| AppError::InvalidInput(format!("the Nostr relay {v} {why}"));
    if !v.chars().all(|c| c.is_ascii_graphic()) {
        return Err(bad("must be plain ASCII with no spaces"));
    }
    let u = url::Url::parse(v).map_err(|_| bad("is not a URL"))?;
    if !u.username().is_empty() || u.password().is_some() {
        return Err(bad("must not carry a user name or password"));
    }
    match u.scheme() {
        "wss" => Ok(()),
        "ws" if crate::http::is_loopback_url(&u) => Ok(()),
        _ => Err(bad("must be wss://, or ws:// to this machine")),
    }
}

/// `cfg` with the Nostr relays the user typed, checked (an empty list
/// means the network's defaults).
pub fn with_nostr(mut cfg: Config, relays: &[String]) -> Result<Config, AppError> {
    let relays: Vec<String> = relays
        .iter()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    if relays.len() > MAX_NOSTR_RELAYS {
        return Err(AppError::InvalidInput(format!(
            "at most {MAX_NOSTR_RELAYS} Nostr relays"
        )));
    }
    for r in &relays {
        check_nostr_url(r)?;
    }
    cfg.nostr_relays = relays;
    Ok(cfg)
}

/// The sources of `cfg`. A `bitcoind+` source gets the bitcoind login, given
/// next to its URL and never written into it: the URL stays the one the
/// settings hold and the secure window showed, whatever the login contains.
/// The user name ends at the first colon; the rest is the password as typed.
pub fn sources(cfg: &Config) -> Result<Vec<Box<dyn BtcSource>>, AppError> {
    cfg.btc_sources
        .iter()
        .map(|spec| match &cfg.bitcoind_auth {
            Some(auth) if spec.starts_with("bitcoind+") => {
                let (user, pass) = auth.split_once(':').unwrap_or((auth, ""));
                let core = btc_source::BitcoinCore::with_login(spec, user, pass)?;
                Ok(Box::new(core) as Box<dyn BtcSource>)
            }
            _ => btc_source::source_from_spec(spec),
        })
        .collect()
}

/// Where offers and messages go (R11).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Meeting {
    /// The custom `namehold-relay` the user set.
    Relay,
    /// The Nostr relays (set, or the network's defaults).
    Nostr,
    /// Neither (regtest or simnet with nothing named).
    None,
}

impl Meeting {
    pub fn as_str(self) -> &'static str {
        match self {
            Meeting::Relay => "relay",
            Meeting::Nostr => "nostr",
            Meeting::None => "none",
        }
    }
}

/// The custom relay when one is set, otherwise the Nostr relays.
pub fn meeting_point(cfg: &Config, network: Network) -> Meeting {
    if !cfg.relay_url.is_empty() {
        Meeting::Relay
    } else if !cfg.nostr(network).is_empty() {
        Meeting::Nostr
    } else {
        Meeting::None
    }
}

/// Where offers and messages go, in words for the secure window: the
/// custom relay's URL, or the Nostr relays.
pub fn meeting_point_text(cfg: &Config, network: Network) -> String {
    match meeting_point(cfg, network) {
        Meeting::Relay => cfg.relay_url.clone(),
        Meeting::Nostr => format!("Nostr relays {}", cfg.nostr(network).join(", ")),
        Meeting::None => "none".into(),
    }
}

/// The client of [`meeting_point`]; `None` when there is none.
pub fn relay(cfg: &Config, network: Network) -> Result<Option<Box<dyn MeetingPoint>>, AppError> {
    Ok(match meeting_point(cfg, network) {
        Meeting::Relay => Some(Box::new(RelayClient::new(&cfg.relay_url)?)),
        Meeting::Nostr => Some(Box::new(NostrMeetingPoint::new(NostrClient::new(
            cfg.nostr(network),
        )))),
        Meeting::None => None,
    })
}

pub fn watchtower(cfg: &Config) -> Result<Option<RelayClient>, AppError> {
    if cfg.watchtower_url.is_empty() {
        return Ok(None);
    }
    RelayClient::new(&cfg.watchtower_url).map(Some)
}

pub fn policy(network: Network) -> Policy {
    Policy::for_network(network)
}

/// The sync step: one exchange tick for `profile_id`, best effort, run by
/// the app and the daemon (`commands::sync::run_sync_steps`). It sends only
/// transactions the user signed at a Commit (spec R13, SECURITY.md).
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn sync_step(db_path: &str, profile_id: &str) {
    let Ok(conn) = crate::db::connection::open_migrated(db_path) else {
        return;
    };
    // Best effort like every sync step: no account means the exchange is off.
    let Ok(Some(account)) = crate::exchange_io::store::account(&conn, profile_id) else {
        return;
    };
    let Some(network) = Network::from_str_opt(&account.network) else {
        return;
    };
    let Ok(settings) = crate::db::queries::get_settings(&conn) else {
        return;
    };
    let cfg = config(&settings, network);
    let srcs = match sources(&cfg) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("exchange: Bitcoin sources: {e}");
            Vec::new()
        }
    };
    let relay = relay(&cfg, network).ok().flatten();
    let watch = watchtower(&cfg).ok().flatten();
    // The same gate as the commands (R17): a profile moved to a remote node
    // after its Commit must not reveal on that node's word, so the step runs
    // without an HNS node and the trade reads "can't check the HNS chain".
    let kind = crate::db::queries::get_wallet_profile(&conn, profile_id)
        .ok()
        .flatten()
        .map(|p| p.kind)
        .unwrap_or_default();
    let now = now_secs();
    // A node the rule refuses, or light mode that is not ready (spec
    // 2026-12-08 R2), is not used: the step runs without an HNS node. In
    // light mode the meeting point waits too: a take or an answer read now
    // would keep terms whose lock address is not watched (R3).
    let mut relay = relay;
    // A light-mode node the rule allows but that is not ready (it rereads,
    // or is behind): no step, but the Seller's spend alarm is still judged
    // (spec 2026-12-08 R9), since a node kept from the Buyer's claim is
    // exactly one that may stay behind.
    let mut alarm_node = None;
    let node = match crate::noncustodial::rpc::NodeRpcClient::for_profile(&conn, profile_id) {
        Ok(n) => match step_node(&kind, &n, &settings, profile_id, network, now).await {
            Ok(()) => Some(n),
            Err(why) => {
                eprintln!("exchange: {profile_id}: HNS not read or sent this step: {why}");
                if crate::noncustodial::node_rpc::NodeRpc::light_wallet(&n) {
                    relay = None;
                    if node_refusal(&kind, &n, &settings).is_none() {
                        alarm_node = Some(n);
                    }
                }
                None
            }
        },
        Err(_) => None,
    };
    let ctx = crate::exchange_io::job::Ctx {
        conn: &conn,
        profile_id,
        network,
        policy: policy(network),
        node: node
            .as_ref()
            .map(|n| n as &dyn crate::noncustodial::node_rpc::NodeRpc),
        sources: &srcs,
        relay: relay.as_deref(),
        watchtower: watch
            .as_ref()
            .map(|r| r as &dyn crate::exchange_io::meeting::Watchtower),
        now,
    };
    // Light mode's explorer (spec 2026-12-08 R7, R8); a full node's step
    // asks it nothing.
    let explorer = crate::exchange_io::light::explorer(&settings, network);
    let explorer_ref = explorer
        .as_ref()
        .map(|e| e as &dyn crate::exchange_io::light::LockExplorer);
    let mut report = crate::exchange_io::job::tick_with(&ctx, explorer_ref).await;
    if let Some(n) = &alarm_node {
        let alarm_ctx = crate::exchange_io::job::Ctx {
            node: Some(n as &dyn crate::noncustodial::node_rpc::NodeRpc),
            ..ctx
        };
        match crate::exchange_io::job::alarm_pass(&alarm_ctx, explorer_ref).await {
            Ok(events) => report.events.extend(events),
            Err(e) => report.errors.push(format!("spend alarm: {e}")),
        }
    }
    for e in &report.errors {
        eprintln!("exchange: {profile_id}: {e}");
    }
    let notify = settings
        .get("deadline_notify_enabled")
        .is_none_or(|v| v.trim() != "false");
    for ev in &report.events {
        eprintln!("exchange: {profile_id}: {ev:?}");
        if notify {
            let (summary, body) = crate::exchange_io::job::event_text(ev);
            if let Err(e) = crate::daemon::watched_names::emit_os_notification(&summary, &body) {
                eprintln!("exchange: notification not shown: {e}");
            }
        }
    }
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
