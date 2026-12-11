//! App-managed hsd node lifecycle.
//!
//! Reads are node-free (explorer); a node is needed only to broadcast/sync. The
//! app can start hsd against a user-chosen data directory (`hsd_prefix` setting)
//! so a large chain lands on, say, an external volume instead of `~/.hsd`. The
//! api-key and network are kept in sync with the RPC the app itself uses (the
//! active profile's effective key, else the key the app generated for its own
//! node, and the active profile's network), so "the node the app starts" and
//! "the node the app talks to" are the same node.

use crate::commands::active_profile::{active_profile_network, active_profile_network_opt};
use crate::commands::local_node::{
    resolve_configured_base, resolve_data_dir_for_network, OUTSIDE_NODE_NOT_STOPPED,
};
use crate::db;
use crate::error::AppError;
use crate::noncustodial::network::Network;
use crate::noncustodial::rpc::{ChainSource, NodeRpcClient};
use crate::AppState;
use std::process::{Command, Stdio};
use tauri::State;
use tokio::time::{sleep, Duration};

/// First usable hsd path given an explicit override and an ordered candidate
/// list. An explicit override is returned verbatim; otherwise the first
/// existing candidate wins. The app's own callers pass no override: a
/// configured `hsd_path` goes through [`hsd_binary_to_run`], which checks it.
/// Returns `None` if nothing matches (caller falls back to `which`/PATH).
/// Pure (no env reads) so it's unit-testable.
pub(crate) fn pick_hsd_path(override_path: Option<&str>, candidates: &[String]) -> Option<String> {
    if let Some(p) = override_path {
        let p = p.trim();
        if !p.is_empty() {
            return Some(p.to_string());
        }
    }
    candidates
        .iter()
        .find(|c| std::path::Path::new(c).exists())
        .cloned()
}

/// Common hsd install locations to probe (a GUI-launched app has a minimal PATH,
/// so the user's shell PATH isn't available — we must look in the usual dirs).
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn hsd_candidates() -> Vec<String> {
    // The app's own bundle is not among them: `hsd_binary_to_run` ranks it
    // above every hsd found on the system (spec 2026-12-08 R8).
    let mut candidates: Vec<String> = vec![
        "/opt/homebrew/bin/hsd".to_string(),
        "/usr/local/bin/hsd".to_string(),
    ];
    if let Ok(home) = std::env::var("HOME") {
        candidates.push(format!("{home}/.npm-global/bin/hsd"));
        candidates.push(format!("{home}/.npm/bin/hsd"));
        candidates.push(format!("{home}/.local/bin/hsd"));
        // nvm-managed node installs: ~/.nvm/versions/node/<ver>/bin/hsd
        if let Ok(entries) = std::fs::read_dir(format!("{home}/.nvm/versions/node")) {
            for e in entries.flatten() {
                let cand = e.path().join("bin/hsd");
                if cand.exists() {
                    candidates.push(cand.to_string_lossy().to_string());
                }
            }
        }
    }
    candidates
}

/// hsd's start script inside a bundle rooted at `root`.
pub(crate) fn bundle_script(root: &std::path::Path) -> std::path::PathBuf {
    root.join("node_modules")
        .join("hsd")
        .join("bin")
        .join("hsd")
}

/// The Node.js executable of a bundle rooted at `root`.
fn bundle_node(root: &std::path::Path) -> std::path::PathBuf {
    root.join(if cfg!(windows) { "node.exe" } else { "node" })
}

/// The folder of the bundle the app runs: the installed bundle of an id this
/// version accepts, under `~/.namehold/hsd/` (spec 2026-12-08 R6, R11).
#[cfg_attr(coverage_nightly, coverage(off))]
fn managed_bundle_root() -> Option<std::path::PathBuf> {
    crate::commands::hsd_bundle::installed_bundle().map(|(_, root)| root)
}

/// The start script of the app's hsd bundle, when the bundle is there.
#[cfg_attr(coverage_nightly, coverage(off))]
fn bundled_hsd_script() -> Option<String> {
    let root = managed_bundle_root()?;
    let script = bundle_script(&root);
    bundle_node_for(&script, Some(&root)).map(|_| script.to_string_lossy().to_string())
}

/// The Node.js that runs `program`: the app's bundle's own, and only when
/// `program` is that bundle's start script. A script of the same shape
/// anywhere else (a configured `hsd_path`, an install found on the system)
/// gets none: the user confirmed that file, not an executable beside it.
pub(crate) fn bundle_node_for(
    program: &std::path::Path,
    managed_root: Option<&std::path::Path>,
) -> Option<std::path::PathBuf> {
    let root = managed_root?;
    let node = bundle_node(root);
    (program == bundle_script(root) && program.is_file() && node.is_file()).then_some(node)
}

/// The command that runs the hsd at `binary`. The app's bundle is a script
/// beside its own Node.js and runs as `node <script>`: Windows runs no script
/// by its first line, and elsewhere that line would pick whatever `node` the
/// system has. Any other program runs as it is. On Windows the process gets
/// no console window.
pub(crate) fn hsd_program(binary: &str) -> Command {
    hsd_program_under(binary, managed_bundle_root().as_deref())
}

/// [`hsd_program`] with the app's bundle folder given.
pub(crate) fn hsd_program_under(binary: &str, managed_root: Option<&std::path::Path>) -> Command {
    #[allow(unused_mut)]
    let mut cmd = match bundle_node_for(std::path::Path::new(binary), managed_root) {
        Some(node) => {
            let mut cmd = Command::new(node);
            cmd.arg(binary);
            cmd
        }
        None => Command::new(binary),
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        /// CREATE_NO_WINDOW
        const NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(NO_WINDOW);
    }
    cmd
}

/// Locate an hsd installed on the system: an explicit override first, then
/// common install dirs, then `which hsd`, then the bare name (resolved via
/// PATH). The app's own bundle is ranked above all of these by
/// [`hsd_binary_to_run`].
// IO shell: the `which hsd` fallback depends on the system PATH and cannot be
// exercised deterministically in unit tests. Covered by integration tests.
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn find_hsd_binary(override_path: Option<&str>) -> String {
    if let Some(found) = pick_hsd_path(override_path, &hsd_candidates()) {
        return found;
    }
    if let Ok(output) = Command::new("which").arg("hsd").output() {
        if output.status.success() {
            let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !path.is_empty() {
                return path;
            }
        }
    }
    "hsd".to_string()
}

/// The explicit `hsd_path` setting, if set and non-empty. Only
/// `update_protected_settings` writes it, after the user confirmed the path in
/// the secure window; `update_setting` refuses it.
// Best effort: settings that cannot be read leave no path chosen, and the
// program is then auto-detected among the usual install locations, never a
// path anyone typed.
fn configured_hsd_path(state: &AppState) -> Option<String> {
    let db = state.db.lock().ok()?;
    let settings = db::queries::get_settings(&db).ok()?;
    settings
        .get("hsd_path")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Where the hsd the app runs comes from (`node_status`'s `binary_source`,
/// spec 2026-12-08 R8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HsdSource {
    /// The `hsd_path` setting.
    Configured,
    /// The bundle Namehold downloaded into its own folder.
    Bundled,
    /// An hsd found in the usual install places or on PATH.
    System,
    /// Nothing found: the bare name `hsd` is tried, and fails to start.
    None,
}

impl HsdSource {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            HsdSource::Configured => "configured",
            HsdSource::Bundled => "bundled",
            HsdSource::System => "system",
            HsdSource::None => "none",
        }
    }
}

/// Which hsd runs, in the order of spec 2026-12-08 R8: the configured path
/// (checked by `check_configured`; one that fails is refused, never swapped
/// for another program), else the app's bundle, else the first system hsd
/// `find_system` finds. Pure, so the order is unit-tested.
pub(crate) fn rank_hsd(
    configured: Option<&str>,
    bundled: Option<String>,
    check_configured: impl FnOnce(&str) -> Result<String, AppError>,
    find_system: impl FnOnce() -> Option<String>,
) -> Result<(String, HsdSource), AppError> {
    if let Some(path) = configured {
        return check_configured(path.trim()).map(|p| (p, HsdSource::Configured));
    }
    if let Some(script) = bundled {
        return Ok((script, HsdSource::Bundled));
    }
    Ok(match find_system() {
        Some(found) => (found, HsdSource::System),
        None => ("hsd".to_string(), HsdSource::None),
    })
}

/// The hsd program to run and where it comes from ([`rank_hsd`]). A
/// configured path is checked again with the rule it was confirmed under
/// (`protected_settings::validate_hsd_path`: an absolute path to a regular,
/// executable file) and its canonical path is run; one that fails it, such
/// as a path stored before the rule existed, is refused rather than run or
/// swapped for another program.
// IO shell: auto-detection reads the system PATH (see `find_hsd_binary`).
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn hsd_binary_to_run(configured: Option<&str>) -> Result<(String, HsdSource), AppError> {
    rank_hsd(
        configured,
        bundled_hsd_script(),
        crate::protected_settings::validate_hsd_path,
        || {
            let found = find_hsd_binary(None);
            (found != "hsd").then_some(found)
        },
    )
}

/// `hsd --version`, if the binary runs.
/// Visibility: `pub(crate)` solely for unit-test access — no behavior change.
pub(crate) fn get_hsd_version(binary: &str) -> Option<String> {
    let output = hsd_program(binary).arg("--version").output().ok()?;
    if output.status.success() {
        let v = String::from_utf8_lossy(&output.stdout).trim().to_string();
        (!v.is_empty()).then_some(v)
    } else {
        None
    }
}

/// What identifies a program file for [`cached_hsd_version`]: its size and
/// modification time. `None` for a program that is no file.
pub(crate) type ProgramStamp = Option<(u64, std::time::SystemTime)>;

/// The last version asked: the program, its stamp, and the answer.
pub(crate) type VersionCache =
    std::sync::Mutex<Option<(String, (u64, std::time::SystemTime), Option<String>)>>;

/// `probe`'s answer for `binary`, asked once per program file: the same path
/// with the same size and modification time answers from `cache`. An hsd
/// that is no file (`stamp` `None`) is asked every time, so a fresh install
/// shows at the next poll. `node_status` runs every few seconds and asking
/// is a whole Node.js start (a quarter of a second and ~50 MB, more on
/// Windows), which it no longer pays at each poll.
pub(crate) fn cached_hsd_version(
    cache: &VersionCache,
    binary: &str,
    stamp: ProgramStamp,
    probe: impl FnOnce() -> Option<String>,
) -> Option<String> {
    let Some(stamp) = stamp else {
        return probe();
    };
    let mut guard = match cache.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    if let Some((path, at, version)) = guard.as_ref() {
        if path == binary && *at == stamp {
            return version.clone();
        }
    }
    let version = probe();
    *guard = Some((binary.to_string(), stamp, version.clone()));
    version
}

/// [`get_hsd_version`] through one process-wide [`cached_hsd_version`].
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn hsd_version_for_status(binary: &str) -> Option<String> {
    static CACHE: VersionCache = std::sync::Mutex::new(None);
    let stamp = std::fs::metadata(binary)
        .ok()
        .filter(|m| m.is_file())
        .and_then(|m| Some((m.len(), m.modified().ok()?)));
    cached_hsd_version(&CACHE, binary, stamp, || get_hsd_version(binary))
}

/// Minimum supported hsd release line. Below this, the wallet's index-flag and
/// RPC-shape assumptions (`--index-address`/`--index-tx`, `getblockchaininfo`
/// fields this code reads) aren't guaranteed to hold — hsd 8.x is what's been
/// verified against.
pub(crate) const HSD_MIN_VERSION: (u32, u32, u32) = (8, 0, 0);

/// Parse a semver-ish "major[.minor[.patch]]" prefix out of `hsd --version`
/// output. Tolerates a leading `v`/`V`, a trailing pre-release/build suffix
/// (`-rc.1`, `+build.5`), surrounding whitespace, and a missing minor/patch
/// (defaulted to 0). Returns `None` when no leading integer major version can
/// be found (empty input, garbage, or a lone `v`/`V` with no digits).
pub(crate) fn parse_hsd_version(raw: &str) -> Option<(u32, u32, u32)> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let s = s.strip_prefix(['v', 'V']).unwrap_or(s);
    let core = s
        .split(|c: char| c == '-' || c == '+' || c.is_whitespace())
        .next()?;
    if core.is_empty() {
        return None;
    }
    let mut parts = core.split('.');
    let major: u32 = parts.next()?.parse().ok()?;
    let minor: u32 = match parts.next() {
        Some(p) => p.parse().ok()?,
        None => 0,
    };
    let patch: u32 = match parts.next() {
        Some(p) => p.parse().ok()?,
        None => 0,
    };
    Some((major, minor, patch))
}

/// Render a `(major, minor, patch)` tuple as `"major.minor.patch"` for error text.
fn format_version(v: (u32, u32, u32)) -> String {
    format!("{}.{}.{}", v.0, v.1, v.2)
}

/// The configured hsd data directory, or hsd's own default (`~/.hsd`) when
/// unset, for the active profile's network.
///
/// The network is read through the reader that degrades to mainnet, which is
/// fine for *reporting* a path and not for acting on one. A caller that
/// spawns a node, moves chain data, or otherwise commits to a directory
/// resolves the network itself and calls
/// [`resolve_data_dir_for_network`], so the answer it refused to guess is the
/// answer it uses.
fn resolve_data_dir(state: &AppState) -> Result<String, AppError> {
    let network = active_profile_network(state);
    resolve_data_dir_for_network(state, network)
}

/// Whether the hsd we started this session for `network` is still alive. Reaps
/// a child that has exited (clearing its handle) so the status reflects
/// reality.
// The `Some(child)` arm calls child.try_wait() on a real OS process handle,
// reachable only after start_hsd has spawned a child. Exercised by the
// fake-hsd integration tests in tests/node_lifecycle_tests.rs.
#[cfg_attr(coverage_nightly, coverage(off))]
fn is_running(state: &AppState, network: Network) -> Result<bool, AppError> {
    Ok(matches!(
        crate::commands::local_node::own_node(state, network),
        Some(crate::commands::local_node::OwnNode::Child)
    ))
}

/// A successful node RPC probe: the node answered `getblockchaininfo`.
struct NodeProbe {
    height: i64,
    /// Sync progress 0.0..=1.0, when the node reports it.
    verification_progress: Option<f64>,
    /// `getblockchaininfo.headers`: for hsd, its own chain height.
    headers: Option<i64>,
    /// Network the node reports via `getblockchaininfo.chain` (`"main"` /
    /// `"testnet"` / `"regtest"` / `"simnet"`), when present. Used to refuse a
    /// node whose chain disagrees with the active profile's network before the
    /// wallet ever treats it as authoritative — the guard that stops a regtest
    /// profile adopting (or spawning into) a mainnet chain.
    chain: Option<String>,
}

/// Probe hsd RPC and update the `node_rpc_alive` flag on AppState.
/// Returns true if RPC answered, false otherwise. Used by the backend probe
/// loop and by callers that already probe RPC (to avoid a duplicate probe).
pub(crate) async fn probe_and_update(state: &AppState) -> bool {
    let alive = probe_node(state).await.is_some();
    if alive {
        note_active_own_node_answered(state);
    }
    state
        .node_rpc_alive
        .store(alive, std::sync::atomic::Ordering::Relaxed);
    alive
}

/// The authoritative "is the node actually answering?" check: probe the node RPC
/// (same `getblockchaininfo` call the sync + write-capability paths use). Returns
/// `Some` only when the RPC answers — this is what `connected` is based on,
/// since process liveness is not proof the RPC server is up. Carries sync
/// progress so the UI can show how far the node has caught up.
async fn probe_node(state: &AppState) -> Option<NodeProbe> {
    probe_with(&active_node_client(state)?).await
}

/// The active wallet's node answered: when it is the app's own, remember when,
/// so its silence counts from this answer (the stuck-node rule and watchdog).
fn note_active_own_node_answered(state: &AppState) {
    if let Some(network) = active_profile_network_opt(state) {
        crate::commands::local_node::note_own_node_answered(state, network);
    }
}

/// The RPC client of the node [`probe_node`] asks.
fn active_node_client(state: &AppState) -> Option<NodeRpcClient> {
    // Builds the client under the db lock and drops it on return — never
    // hold the db mutex across an await.
    // Per-profile node override routing (ADR-001): probe the active profile's
    // effective node config (per-profile override -> global settings ->
    // built-in default) so the tray/status reflects the active profile's node.
    // With no active profile at all there is no override to honour, so global
    // is the whole answer; a profile whose own config will not resolve is a
    // configuration error, and this probe reports "cannot tell" rather than
    // quietly describing a node the profile does not use.
    let db = state.db.lock().ok()?;
    match db::queries::get_active_profile_id(&db) {
        // No active profile — the id is stored as an empty string, not an
        // error — so there is nothing that could override, and global is
        // the whole answer.
        Ok(id) if id.is_empty() => {
            let settings = db::queries::get_settings(&db).ok()?;
            Some(NodeRpcClient::from_settings(&settings))
        }
        Ok(profile_id) => NodeRpcClient::for_profile(&db, &profile_id).ok(),
        Err(_) => None,
    }
}

/// [`probe_node`] for one wallet profile's node, whichever wallet is active.
async fn probe_profile_node(state: &AppState, profile_id: &str) -> Option<NodeProbe> {
    let client = {
        let db = state.db.lock().ok()?;
        NodeRpcClient::for_profile(&db, profile_id).ok()?
    };
    probe_with(&client).await
}

async fn probe_with(client: &NodeRpcClient) -> Option<NodeProbe> {
    client
        .get_blockchain_info()
        .await
        .ok()
        .map(|info| NodeProbe {
            height: info.blocks,
            verification_progress: info.verification_progress,
            headers: info.headers,
            chain: info.chain,
        })
}

/// Node status for the Settings UI + status strip. `connected` (RPC answers) is
/// the authoritative signal; `process_alive` only reflects the child we spawned.
#[tauri::command]
pub async fn node_status(state: State<'_, AppState>) -> Result<serde_json::Value, AppError> {
    let configured = configured_hsd_path(&state);
    let ranked = hsd_binary_to_run(configured.as_deref());
    let binary_source = ranked
        .as_ref()
        .map(|(_, source)| source.as_str())
        .unwrap_or("configured");
    let binary = ranked.map(|(path, _)| path);
    let version = binary.as_deref().ok().and_then(hsd_version_for_status);
    let data_dir = resolve_data_dir(&state)?;
    let process_alive = match active_profile_network_opt(&state) {
        Some(network) => is_running(&state, network)?,
        None => false,
    };
    let probe = probe_node(&state).await;
    if probe.is_some() {
        note_active_own_node_answered(&state);
    }
    // Whose node this is (spec 2026-10-24 R7, R11): this session's child, or
    // the node an earlier session left (its pid file), is own; a node that
    // answers otherwise is outside, and Stop never touches it.
    let own = match active_profile_network_opt(&state) {
        Some(network) => crate::commands::local_node::own_node(&state, network).is_some(),
        None => false,
    };
    // An own node silent long after its start is not starting but stuck: its
    // process (and its port) live on while it answers nothing.
    let not_answering = own
        && probe.is_none()
        && active_profile_network_opt(&state).is_some_and(|network| {
            !crate::commands::local_node::own_node_may_still_be_starting(&state, network)
        });
    // An own node that answered before and is silent now, within the grace:
    // busy, not starting. Light mode's node is, for a minute or two, when it
    // rolls its chain back to reread it for a new wallet (hsd then fails its
    // own `getblockchaininfo`).
    let busy = own
        && probe.is_none()
        && !not_answering
        && active_profile_network_opt(&state).is_some_and(|network| {
            crate::commands::local_node::own_node_silence_and_answered(&state, network)
                .is_some_and(|(_, answered)| answered)
        });
    let ownership = if own {
        "own"
    } else if probe.is_some() {
        "outside"
    } else {
        "none"
    };
    // Keep the shared liveness flag in sync — the tray reads this to decide
    // whether to show "Running" or "Stopped" without doing its own RPC probe.
    state
        .node_rpc_alive
        .store(probe.is_some(), std::sync::atomic::Ordering::Relaxed);
    // Read node_mode setting to determine SPV vs full node behavior.
    let node_mode = {
        let db = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
        let settings = db::queries::get_settings(&db)?;
        let network = crate::commands::active_profile::active_profile_network_opt_from_conn(&db);
        crate::noncustodial::rpc::resolve_node_mode_for(&settings, network)
    };
    // When the RPC isn't answering, surface WHY the last start failed (the hsd log
    // persists past `start_hsd`'s short watch window), so a failed start never
    // shows as a silent "Starting…/Stopped".
    // A configured program that is refused is why no start can succeed.
    let err = match (&probe, &binary) {
        (Some(_), _) => None,
        (None, Err(refused)) => Some((refused.to_string(), false)),
        // An own node that runs has not failed to start, whatever error
        // lines its log holds (a node that fails one RPC call logs a stack):
        // the only thing to say about it is that it has stopped answering.
        (None, Ok(_)) if own => not_answering.then(|| (not_answering_sentence(&state), false)),
        // A node the user stopped did not fail to start, whatever its log
        // holds (see `local_node::note_stopped`).
        (None, Ok(_))
            if active_profile_network_opt(&state)
                .is_some_and(crate::commands::local_node::stopped_by_user) =>
        {
            None
        }
        // A refused start comes before hsd writes a log, and is newer than it.
        (None, Ok(_)) => active_profile_network_opt(&state)
            .and_then(crate::commands::local_node::start_failure)
            .map(|msg| (msg, false))
            .or_else(|| node_start_error(&data_dir)),
    };
    let (last_error, index_mismatch) = match err {
        Some((msg, mismatch)) => (Some(msg), mismatch),
        None => (None, false),
    };
    // The one verdict the read and write gates use, for a full node and an
    // SPV node alike. An SPV node holds headers only, so its blocks always
    // equal its headers; what tells a node at the tip from one that is still
    // fetching headers, or rereading them for a new light wallet (about half
    // an hour on mainnet), is the progress. With no sync metadata at all,
    // assume synced (regtest with a single miner), as the gates do.
    let node_synced = probe
        .as_ref()
        .map(|p| {
            crate::noncustodial::rpc::chain_synced(
                p.height,
                p.headers,
                p.verification_progress,
                /* assume_when_unknown */ true,
            )
        })
        .unwrap_or(false);
    // The total to show next to the height while the node syncs: hsd's
    // `headers` is its own height, so ask its peers how high the chain is.
    let network_height = match &probe {
        Some(p) if !node_synced => match active_node_client(&state) {
            Some(client) => client
                .get_peer_info()
                .await
                .ok()
                .and_then(|peers| crate::noncustodial::rpc::network_height(&peers, p.height)),
            None => None,
        },
        _ => None,
    };
    let read_source = if node_mode.is_spv() {
        // SPV mode always uses explorer for data reads (no --index-address).
        "explorer"
    } else if probe.is_some() && node_synced {
        "local"
    } else {
        "explorer"
    };

    Ok(serde_json::json!({
        // The program that runs, or the refused configured path.
        "binary": binary.as_deref().ok().or(configured.as_deref()).unwrap_or_default(),
        "binary_found": version.is_some(),
        "binary_source": binary_source,
        "bundle": crate::commands::hsd_bundle::pinned_bundle().map(|a| serde_json::json!({
            "id": crate::commands::hsd_bundle::BUNDLE_ID,
            "url": a.url,
            "size": a.size,
            "sha256": a.sha256,
        })),
        // The bundle installed under the app's folder that this version
        // runs, `{id, current}`, or null (R11, R14).
        "installed_bundle": crate::commands::hsd_bundle::bundles_dir()
            .and_then(|dir| crate::commands::hsd_bundle::installed_bundle_status(&dir)),
        // Whether this system is one Namehold can run a node on at all: the
        // first-run screen turns the node choices off where it is not.
        "own_node_supported": crate::commands::local_node::own_node_supported(),
        "version": version,
        "data_dir": data_dir,
        // No active wallet, no network: the UI then names none (R8).
        "network": active_profile_network_opt(&state).map(Network::as_str),
        "process_alive": process_alive,
        "ownership": ownership,
        "starting": own && probe.is_none() && !not_answering && !busy,
        // An own node that answered before and does not right now, within the
        // grace: running and busy, neither starting nor stuck.
        "busy": busy,
        // An own node whose process lives on long after its start without
        // answering (spec 2026-10-24 R11): Stop, then Start.
        "not_answering": not_answering,
        "connected": probe.is_some(),
        "height": probe.as_ref().map(|p| p.height),
        "verification_progress": probe.as_ref().and_then(|p| p.verification_progress),
        "headers": probe.as_ref().and_then(|p| p.headers),
        // The highest height the node's peers report, while it syncs and only
        // when above its own: the sync total.
        "network_height": network_height,
        // The shared `chain_synced` verdict. Reported so the UI reads the one
        // rule the read/write gates use rather than re-deriving it from
        // height/headers/progress and drifting from what reads actually do.
        "synced": node_synced,
        "last_error": last_error,
        // True when the failure is a chain/index-flag mismatch hsd can't fix in
        // place — the UI offers a one-click re-sync for this case.
        "index_mismatch": index_mismatch,
        // Current read source: "local" (node synced) or "explorer" (fallback).
        "read_source": read_source,
        // Node operating mode: "full" or "spv".
        "node_mode": node_mode.as_str(),
    }))
}

/// What a stuck own node's status says: how long it has been silent and what
/// to do about it.
fn not_answering_sentence(state: &State<'_, AppState>) -> String {
    let Some(network) = active_profile_network_opt(state) else {
        return "The node is running but does not answer. Stop it and start it again.".into();
    };
    let since = match crate::commands::local_node::own_node_silence_and_answered(state, network) {
        Some((silence, true)) => format!(" for {}", age_words(silence)),
        Some((age, false)) => format!(" since it started {} ago", age_words(age)),
        None => String::new(),
    };
    format!(
        "The {} node is running but has not answered{since}. Stop it and start it again.",
        network.display_name()
    )
}

/// A duration as people say it: minutes under two hours, hours under two
/// days, then days.
pub(crate) fn age_words(age: std::time::Duration) -> String {
    let mins = age.as_secs() / 60;
    match mins {
        m if m < 120 => format!("{m} minutes"),
        m if m < 48 * 60 => format!("{} hours", m / 60),
        m => format!("{} days", m / (24 * 60)),
    }
}

/// Whether one hsd log line signals that the node failed to start, as opposed
/// to the noise a healthy node makes while it syncs.
///
/// Pure so it can be tested against real log shapes without a filesystem. Its
/// only caller runs when the node's RPC is *not* answering, which sets the
/// trade-off: a false positive relabels "still starting" as "failed to start"
/// on a node that is unreachable either way, while a false negative leaves a
/// genuinely broken node reporting nothing at all. The matchers are therefore
/// deliberately broad, and `Cannot ` stays broad for that reason even though it
/// would match a benign "Cannot find …" outside a tagged module line.
///
/// `bind` on its own is gone: the address-in-use failure it was there for
/// arrives as `bind EADDRINUSE`, which `EADDRINUSE` already catches, while the
/// bare substring also matched "binding", "rebinding" and any data-dir path
/// with those letters in it.
pub(crate) fn is_fatal_startup_line(line: &str) -> bool {
    // Peer/network socket errors are routine during sync — never fatal.
    if line.contains("(net)") || line.contains("(peer)") {
        return false;
    }
    // hsd's own error-level log lines, plus the well-known fatal shapes:
    //   - "[error]" level entries
    //   - "Cannot retroactively enable … indexing" (index mismatch)
    //   - address-in-use failures (another node already on the port)
    //   - an uncaught error/exception surfacing on startup
    line.contains("[error]")
        || line.contains("Cannot ")
        || line.contains("EADDRINUSE")
        || line.contains("already in use")
        || line.contains("address in use")
        || line.contains("Uncaught")
        || line.contains("uncaught exception")
        || line.contains("cannot open")
        || line.contains("Cannot open")
}

/// If `<data_dir>/namehold-hsd.log` records a startup failure, return
/// `(human_reason, is_index_mismatch)`. `None` when there's no log or it doesn't
/// look like an error. The index-mismatch case (hsd can't retro-enable an index)
/// gets specific guidance and flags the UI to offer a one-click re-sync.
pub(crate) fn node_start_error(data_dir: &str) -> Option<(String, bool)> {
    let log_path = std::path::Path::new(data_dir).join("namehold-hsd.log");
    let body = std::fs::read_to_string(&log_path).ok()?;
    let body = body.trim();
    if body.is_empty() {
        return None;
    }
    // hsd logs benign, non-fatal lines that merely contain the substring
    // "Error" — most notably peer-connection failures while it is still syncing:
    //   [debug] (net) Error: Socket Error: ECONNREFUSED (1.2.3.4:12038)
    // Treating any "error" substring as a startup failure cries wolf over a
    // healthy node that is mid-rescan (its RPC simply hasn't come up yet).
    // Only lines that signal a real, fatal startup problem count.
    if !body.lines().any(is_fatal_startup_line) {
        return None;
    }
    let tail: Vec<&str> = body.lines().rev().take(8).collect();
    let tail = tail.into_iter().rev().collect::<Vec<_>>().join("\n");
    if body.contains("retroactively") && body.contains("indexing") {
        Some((
            format!(
                "This chain's indexes don't match what the wallet needs, and hsd can't \
                 change a chain's indexes in place. Re-sync the node data (the old chain \
                 is moved to a backup), or point Node RPC at an already-indexed node.\n\n{tail}"
            ),
            true,
        ))
    } else {
        Some((format!("hsd failed to start:\n\n{tail}"), false))
    }
}

/// The environment variable hsd reads its api-key from. hsd's config reader
/// (bcfg, `parseEnv`) maps `HSD_<NAME>` to the option `<name>` and ranks the
/// environment above hsd.conf and below the command line.
pub(crate) const HSD_API_KEY_ENV: &str = "HSD_API_KEY";

/// The hsd command `start_hsd` spawns, all but its stdio.
///
/// - `--prefix` is the un-scoped base and `--network=<name>` scopes it (see
///   the comment at the spawn in [`start_hsd`]).
/// - The api-key reaches hsd through its environment ([`HSD_API_KEY_ENV`]),
///   never the command line: `ps` shows another account the command line of
///   every process until hsd rewrites its title, and the environment to no
///   one but the owner. An empty key is refused, so Namehold never starts a
///   node that answers without one (hsd turns authentication off by itself
///   on a loopback host when it has no key).
/// - `--no-auth=false` keeps the key in force whatever hsd.conf or an
///   inherited `HSD_NO_AUTH` says: the command line outranks both.
/// - `--log-level=info`: hsd logs at debug by default (`bin/node`), which
///   writes every REST path (`/coin/address/<address>` among them) and every
///   RPC's parameters (raw transactions among them) to `namehold-hsd.log` and
///   to its own `debug.log`. Info keeps what the app and a user read there:
///   the fatal startup lines [`node_start_error`] looks for and the reason a
///   broadcast was refused (hsd logs both at error or warning).
/// - On unix the child runs with umask 077, so every file and directory hsd
///   creates (its `debug.log`, the chain, `hsd.conf`, the node key) is its
///   owner's alone.
pub(crate) fn hsd_command(
    binary: &str,
    prefix: &str,
    api_key: &str,
    node_mode: crate::noncustodial::rpc::NodeMode,
    network: Network,
) -> Result<Command, AppError> {
    hsd_command_under(
        binary,
        prefix,
        api_key,
        node_mode,
        network,
        managed_bundle_root().as_deref(),
    )
}

/// [`hsd_command`] with the app's bundle folder given.
pub(crate) fn hsd_command_under(
    binary: &str,
    prefix: &str,
    api_key: &str,
    node_mode: crate::noncustodial::rpc::NodeMode,
    network: Network,
    managed_root: Option<&std::path::Path>,
) -> Result<Command, AppError> {
    let api_key = api_key.trim();
    if api_key.is_empty() {
        return Err(AppError::Other(
            "refusing to start hsd without an api-key: it would answer anyone on this machine"
                .to_string(),
        ));
    }
    let mut cmd = hsd_program_under(binary, managed_root);
    cmd.arg(format!("--prefix={prefix}"));
    cmd.env(HSD_API_KEY_ENV, api_key);
    cmd.arg("--no-auth=false");
    // Argv outranks hsd.conf and the environment: the wallet sends the node's
    // generated key to 127.0.0.1 alone, so the node listens nowhere else.
    cmd.arg("--http-host=127.0.0.1");
    // The wallet learns its spendable + name-owner coins via `getcoinsbyaddress`
    // (ADDRESS index); `getrawtransaction` (TX index) backs the transaction-history
    // cache AND the pending→confirmed tracking that looks a sent tx up by id.
    //
    // IMPORTANT: hsd cannot retroactively enable an index on an already-synced
    // chain (chaindb.js `verifyFlags` throws "Cannot retroactively enable …
    // indexing"). A chain synced without these must be re-synced from genesis with
    // them — there is no in-place reindex.
    if node_mode.is_spv() {
        // SPV mode: download only block headers, no address/tx indexing.
        // Faster sync, less disk usage. Data reads fall back to explorer.
        cmd.arg("--spv");
    } else {
        cmd.arg("--index-address");
        cmd.arg("--index-tx");
    }
    // Select the network with the canonical `--network=<name>` form. hsd 8.x
    // treats bare positional flags like `--regtest` as unknown and SILENTLY
    // falls back to mainnet — which caused mainnet chains to be written into
    // regtest-scoped data dirs (repeated `_mainnet-contamination-*` quarantines).
    // `--network=` is honored for every network, so we pass it unconditionally,
    // mainnet included, rather than relying on omission.
    cmd.arg(format!("--network={}", network.as_str()));
    cmd.arg("--log-level=info");
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: runs in the forked child before exec; umask is
        // async-signal-safe and changes nothing but the child's mask.
        unsafe {
            cmd.pre_exec(|| {
                libc::umask(0o077);
                Ok(())
            });
        }
    }
    Ok(cmd)
}

/// Whether nothing on this machine holds `port` on the loopback address. Both
/// checks count: a connection finds a listener on any address that takes
/// loopback traffic, which a bind can miss (with `SO_REUSEADDR`, which std sets,
/// BSD and macOS let 127.0.0.1 be bound under a listener on 0.0.0.0), and a bind
/// finds a socket that holds the port without listening yet.
pub(crate) fn loopback_port_is_free(port: u16) -> bool {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(500)).is_err()
        && std::net::TcpListener::bind(addr).is_ok()
}

/// Refuse a start while something holds the port the node would listen on. The
/// probe before this found no usable node there, and hsd only reaches its bind
/// after opening its stores, so the wallet's probes, carrying the new key, would
/// go to the holder first.
fn refuse_a_held_rpc_port(network: Network) -> Result<(), AppError> {
    // The suite's own port is testnet's: a developer's real node on another
    // network must not decide the outcome of a lifecycle test.
    #[cfg(test)]
    if network != Network::Testnet {
        return Ok(());
    }
    let port = network.default_rpc_port();
    if loopback_port_is_free(port) {
        return Ok(());
    }
    Err(AppError::Other(format!(
        "Port {port} on this machine is taken by something that did not answer as a usable {} \
         node, so no node was started. If it is your own hsd, set its Node RPC API key in \
         Settings; otherwise stop whatever holds the port.",
        network.display_name()
    )))
}

/// Create `dir` and any missing parent, each new directory its owner's alone
/// (0700 on unix): the chain, hsd's `debug.log` and its key live there. A
/// directory that already exists keeps its mode; it may be the user's own.
pub(crate) fn create_owner_only_dir(dir: &std::path::Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
    }
    #[cfg(not(unix))]
    std::fs::create_dir_all(dir)
}

/// Make the logs an earlier hsd left in `data_dir` readable by their owner
/// only (0600 on unix): hsd's `debug.log` and its rotated `debug_*.log`, and
/// the previous `namehold-hsd.log.1`. Written at debug level before
/// `--log-level=info`, they map the wallet's addresses and transactions, and
/// hsd created them under the default umask. Best-effort: a file that is not
/// a regular file (a link, say) or not the user's is left alone.
pub(crate) fn tighten_old_hsd_logs(data_dir: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let Ok(entries) = std::fs::read_dir(data_dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let is_log = (name.starts_with("debug") && name.ends_with(".log"))
                || name == "namehold-hsd.log.1";
            // `DirEntry::file_type` does not follow a link.
            if is_log && entry.file_type().is_ok_and(|t| t.is_file()) {
                // Why ignored: tightening is best-effort, a start never
                // fails over an old log.
                let _ =
                    std::fs::set_permissions(entry.path(), std::fs::Permissions::from_mode(0o600));
            }
        }
    }
    #[cfg(not(unix))]
    let _ = data_dir;
}

/// Open a fresh `namehold-hsd.log` (truncated), readable by its owner only
/// (0600 on unix): it is the started hsd's stdout and stderr.
pub(crate) fn create_hsd_log(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        opts.mode(0o600);
        let file = opts.open(path)?;
        // `mode` applies to a new file only; one left from before is
        // tightened too.
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        Ok(file)
    }
    #[cfg(not(unix))]
    opts.open(path)
}

/// Start hsd against the configured data directory. The data dir comes from the
/// `hsd_prefix` setting (default `~/.hsd`); the api-key is the active profile's
/// effective key, or, when none is configured, a key generated for this start
/// ([`crate::noncustodial::node_config::api_key_for_started_node`]);
/// the network mirrors the active profile, so the app talks to exactly the
/// node it started.
// Command::spawn(), Stdio wiring, child.try_wait(), and the startup wait-loop
// require a real hsd binary. The RPC-probe "adopt" path at the top is
// unit-tested (mockito); the spawn/wait/log-tail paths are covered by the
// fake-hsd integration tests in tests/node_lifecycle_tests.rs.
#[tauri::command]
pub async fn start_hsd(state: State<'_, AppState>) -> Result<serde_json::Value, AppError> {
    let network = active_profile_network_opt(&state);
    // A start ends the user's stop: its log speaks for it again.
    if let Some(network) = network {
        crate::commands::local_node::note_stopped(network, false);
    }
    let result = start_hsd_inner(state).await;
    if let Some(network) = network {
        crate::commands::local_node::note_start_result(
            network,
            result.as_ref().err().map(|e| e.to_string()),
        );
    }
    result
}

#[cfg_attr(coverage_nightly, coverage(off))]
async fn start_hsd_inner(state: State<'_, AppState>) -> Result<serde_json::Value, AppError> {
    // Refuse rather than default. Spawning hsd is the one place where guessing
    // mainnet is an action with consequences: it starts a full mainnet chain
    // sync into a data dir the user prepared for another network, and the
    // wallet then reads a chain it has nothing on.
    //
    // Resolved BEFORE the adopt probe so we can refuse to adopt a node that
    // is on the wrong chain (a mainnet node accidentally answering on the
    // profile's port, a leftover from an earlier misconfiguration, etc.).
    let network = active_profile_network_opt(&state).ok_or_else(|| {
        AppError::InvalidInput(
            "no active wallet profile, so there is no network to start a node for — create or \
             select a wallet first"
                .to_string(),
        )
    })?;
    // One start of a network at a time (spec 2026-10-24 R3): a second one is
    // refused here, before it resets this network's log, migrates its data
    // dir or writes its record. Released however this function returns.
    struct Reservation<'a>(&'a AppState, Network);
    impl Drop for Reservation<'_> {
        fn drop(&mut self) {
            match self.0.hsd_starting.lock() {
                Ok(mut g) => g.remove(&self.1),
                Err(poisoned) => poisoned.into_inner().remove(&self.1),
            };
        }
    }
    if !state
        .hsd_starting
        .lock()
        .map_err(|e| AppError::Lock(e.to_string()))?
        .insert(network)
    {
        return Err(AppError::Other(format!(
            "The {} node is already starting.",
            network.display_name()
        )));
    }
    let _reservation = Reservation(&state, network);
    // One own node per network: only this network's own node already
    // running stops a start; another network's does not. That includes one
    // an earlier session left (R6) that is still loading and silent: a
    // second hsd over its data dir would take its record.
    if crate::commands::local_node::own_node(&state, network).is_some() {
        return Err(AppError::Other(format!(
            "The {} node is already running.",
            network.display_name()
        )));
    }
    // The wallet this start is for, read once: a switch while hsd comes up
    // must not make the start probe, or key, another wallet's node.
    let profile_id = {
        let db = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
        db::queries::get_active_profile_id(&db)?
    };

    // A node may already be running (e.g. one started in a previous app session,
    // or the user's own). If its RPC already answers AND it is on the right
    // chain for the active profile, adopt it — never spawn a duplicate, which
    // would only collide on the data-dir lock. A chain mismatch is refused
    // rather than silently adopted: a wallet talking to the wrong chain would
    // treat unrelated coins as its own.
    if let Some(probe) = probe_profile_node(&state, &profile_id).await {
        guard_probe_network(network, probe.chain.as_deref())?;
        state
            .node_rpc_alive
            .store(true, std::sync::atomic::Ordering::Relaxed);
        return Ok(serde_json::json!({
            "connected": true,
            "process_alive": is_running(&state, network)?,
            "height": probe.height,
            "network": network.as_str(),
            "chain": probe.chain,
        }));
    }

    refuse_a_held_rpc_port(network)?;

    // Derived from the network resolved above, not re-read: `resolve_data_dir`
    // asks again through a reader that degrades to mainnet, and this is the
    // directory the chain gets written into. Refusing to guess and then
    // guessing three lines later would be the same bug with extra steps.
    let data_dir = resolve_data_dir_for_network(&state, network)?;
    // Network isolation migration. `resolve_data_dir_for_network` hands back a
    // network-scoped root; make sure the on-disk layout matches before we spawn.
    // Idempotent and non-destructive: it only creates the scoped root and,
    // where a legacy layout left this network's data elsewhere, relocates it —
    // but only when the scoped root does not already hold a chain ("do nothing
    // if we already have"). Mainnet is never touched.
    migrate_network_prefix(&state, network, &data_dir)?;
    // Use the same effective api-key the RPC client uses, resolved through the
    // active profile (per-profile override -> global -> hsd.conf) so the node
    // we start and the node we talk to agree. Reading global settings here
    // handed a profile with its own key a node started with somebody else's.
    // With no key configured, the node gets a key generated for this start,
    // which every profile reaching that node's address reads back once the
    // node's pid record is written below: hsd never runs without one.
    // The mode is the started network's own (spec 2026-10-24 R10).
    let (api_key, node_mode) = {
        let db = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
        let settings = db::queries::get_settings(&db)?;
        let node_mode = crate::noncustodial::rpc::resolve_node_mode_for(&settings, Some(network));
        let api_key =
            crate::noncustodial::node_config::api_key_for_started_node(&db, &profile_id, network)?;

        // No URL is written here: a local-node profile reaches its own
        // network's port at resolution (spec 2026-10-24 R1), and the global
        // URL is every other profile's too (R2).
        (api_key, node_mode)
    };

    create_owner_only_dir(std::path::Path::new(&data_dir))
        .map_err(|e| AppError::Other(format!("cannot create data dir {data_dir}: {e}")))?;

    let (binary, source) = hsd_binary_to_run(configured_hsd_path(&state).as_deref())?;
    // A downloaded hsd runs only as it was checked when it was installed
    // (spec 2026-12-08 R10).
    if source == HsdSource::Bundled {
        if let Some((id, _)) = crate::commands::hsd_bundle::installed_bundle() {
            let dir = crate::commands::hsd_bundle::bundles_dir()
                .ok_or_else(|| AppError::Other("no home folder".into()))?;
            crate::commands::hsd_bundle::verify_installed(&dir, id)?;
            crate::commands::hsd_bundle::stop_module_lookup_at(&dir)?;
        }
    }

    // Refuse to spawn a too-old hsd: it may silently lack the index flags or
    // RPC fields this wallet relies on. If the version can't be determined at
    // all (binary missing, or output we can't parse), don't block here — a
    // missing binary fails naturally at `cmd.spawn()` below with its own clear
    // error, and unparseable-but-present output is more likely a future hsd
    // version's format changing than an actual incompatibility, so we warn and
    // proceed rather than lock users out.
    if let Some(raw) = get_hsd_version(&binary) {
        match parse_hsd_version(&raw) {
            Some(found) if found < HSD_MIN_VERSION => {
                return Err(AppError::Other(format!(
                    "hsd {} (found at {binary}) is older than the minimum supported \
                     version {}. This wallet relies on index flags and RPC behavior \
                     introduced in hsd 8.x. Upgrade hsd — e.g. `npm install -g hsd@latest` \
                     or `brew upgrade hsd` — then try again.",
                    raw.trim(),
                    format_version(HSD_MIN_VERSION),
                )));
            }
            Some(_) => {}
            None => {
                eprintln!(
                    "warning: could not parse hsd version output ({raw:?}) from {binary}; \
                     skipping minimum-version check"
                );
            }
        }
    }

    // A newcomer learns the disk is too small now, not halfway through a
    // day-long sync. Mainnet full nodes only: the others are small.
    if network == Network::Main && !node_mode.is_spv() {
        use crate::commands::local_node::{
            disk_too_small, free_bytes, has_chain_data, MAINNET_NODE_DISK_BYTES,
        };
        let dir = std::path::Path::new(&data_dir);
        let free = free_bytes(dir);
        if disk_too_small(free, MAINNET_NODE_DISK_BYTES, has_chain_data(dir)) {
            return Err(AppError::InvalidInput(format!(
                "The mainnet node needs about {} GB free and this disk has {} GB. Choose a folder \
                 on a larger disk in Settings → Node data directory.",
                MAINNET_NODE_DISK_BYTES / 1_000_000_000,
                free.unwrap_or(0) / 1_000_000_000,
            )));
        }
    }

    // hsd derives the *chain* location from `--prefix` **plus** `--network`:
    // given `--prefix=<base> --network=regtest` it writes the chain to
    // `<base>/regtest`. So we hand hsd the un-scoped *base* as the prefix and
    // let `--network` create the single scoped subdir. Passing the already
    // network-scoped `data_dir` here would make hsd nest again
    // (`<base>/regtest/regtest`); this keeps hsd's chain root identical to the
    // app's `data_dir` (`<base>/regtest`), which the log, RPC, and migration all
    // assume. Mainnet's base *is* its data dir, so this is a no-op there.
    let spawn_prefix = resolve_configured_base(&state)?;
    let mut cmd = hsd_command(&binary, &spawn_prefix, &api_key, node_mode, network)?;
    // Capture hsd's output to a log file so a failed start has a visible reason
    // (port busy, bad data dir, network mismatch) instead of vanishing into null.
    let log_path = std::path::Path::new(&data_dir).join("namehold-hsd.log");
    // Move the last log aside rather than truncate it: an hsd an earlier
    // session left may still write into it (it was that node's stdout), and
    // its lines would bury this child's own reason for exiting — a data-dir
    // LOCK error then read as a bare "exited on startup" under the old node's
    // sync lines. The old node keeps writing into the moved file.
    let _ = std::fs::rename(&log_path, log_path.with_extension("log.1"));
    tighten_old_hsd_logs(std::path::Path::new(&data_dir));
    let log = create_hsd_log(&log_path)
        .map_err(|e| AppError::Other(format!("cannot open hsd log {}: {e}", log_path.display())))?;
    let log_err = log
        .try_clone()
        .map_err(|e| AppError::Other(format!("cannot prepare hsd log: {e}")))?;
    cmd.stdout(Stdio::from(log)).stderr(Stdio::from(log_err));

    let child = cmd
        .spawn()
        .map_err(|e| AppError::Other(format!("failed to start hsd ({binary}): {e}")))?;
    let child_pid = child.id();
    {
        let mut children = state
            .hsd_children
            .lock()
            .map_err(|e| AppError::Lock(e.to_string()))?;
        // Two starts of one network can race between the check above and
        // here (the version probe and the spawn take time). The first child
        // to land keeps the network; the second is stopped, never dropped
        // alive with nobody holding it.
        if let Some(existing) = children.get_mut(&network) {
            if matches!(existing.try_wait(), Ok(None)) {
                drop(children);
                let mut child = child;
                let _ = child.kill();
                let _ = child.wait();
                return Err(AppError::Other(format!(
                    "The {} node is already running.",
                    network.display_name()
                )));
            }
        }
        children.insert(network, child);
        crate::commands::local_node::forget_exit(network);
    }
    // Record the child as this network's own node, so a later session still
    // knows it started it (spec 2026-10-24 R6), and so that the wallet may send
    // it a generated key. Best-effort: without the record the node counts as
    // outside later, which stops nothing and gets it no generated key.
    if let Err(e) =
        crate::commands::local_node::write_pid_file(std::path::Path::new(&data_dir), child_pid)
    {
        eprintln!("start_hsd: could not record the node's pid: {e}");
    }
    {
        let db = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
        db.execute(
            "INSERT INTO audit_log (action, detail) VALUES ('start_hsd', ?1)",
            [serde_json::json!({"data_dir": data_dir, "network": network.as_str()}).to_string()],
        )?;
    }

    // Atomic outcome: wait until the node's RPC actually answers (success), the
    // child exits (failure — surface the log tail), or we time out (still
    // starting — node_status polling flips it green when RPC comes up).
    for _ in 0..30 {
        // Did the child die during startup?
        {
            let mut children = state
                .hsd_children
                .lock()
                .map_err(|e| AppError::Lock(e.to_string()))?;
            let exited = match children.get_mut(&network) {
                Some(child) => matches!(child.try_wait(), Ok(Some(_))),
                None => true,
            };
            if exited {
                children.remove(&network);
                drop(children);
                let tail = read_log_tail(&log_path);
                // A data-dir lock means another hsd already owns this directory.
                if tail.contains("LOCK") || tail.contains("Resource temporarily unavailable") {
                    // Name the URL this wallet reaches the node at: a wallet
                    // its settings send to another port never reaches it, and
                    // the key is not what is wrong then.
                    let node_url = {
                        let db = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
                        NodeRpcClient::for_profile(&db, &profile_id)
                            .map(|c| c.node_url().to_string())
                            .unwrap_or_default()
                    };
                    return Err(AppError::Other(format!(
                        "A node is already running on this data directory ({data_dir}). \
                         The app will use it once it can reach its RPC at {node_url} — set \
                         the Node RPC API key in Settings (or it's read from hsd.conf).{tail}"
                    )));
                }
                return Err(AppError::Other(format!("hsd exited on startup.{tail}")));
            }
        }
        if let Some(probe) = probe_profile_node(&state, &profile_id).await {
            // The node we spawned answered — confirm it came up on the network we
            // asked for before reporting success. A mismatch here means the data
            // dir already held a foreign chain (e.g. a mainnet chain synced into a
            // regtest prefix root because an earlier launch omitted the network
            // flag): hsd loaded that chain instead of an empty one. Refuse rather
            // than report a green "connected" for the wrong chain.
            guard_probe_network(network, probe.chain.as_deref())?;
            state
                .node_rpc_alive
                .store(true, std::sync::atomic::Ordering::Relaxed);
            return Ok(serde_json::json!({
                "connected": true,
                "process_alive": true,
                "height": probe.height,
                "data_dir": data_dir,
                "network": network.as_str(),
                "chain": probe.chain,
            }));
        }
        sleep(Duration::from_millis(500)).await;
    }

    Ok(serde_json::json!({
        "connected": false,
        "process_alive": true,
        "data_dir": data_dir,
        "network": network.as_str(),
        "message": "hsd is still starting; status will update when its RPC responds.",
    }))
}

/// Last few lines of the hsd log, for surfacing a startup failure reason.
pub(crate) fn read_log_tail(path: &std::path::Path) -> String {
    match std::fs::read_to_string(path) {
        Ok(s) if !s.trim().is_empty() => {
            let tail: Vec<&str> = s.trim_end().lines().rev().take(8).collect();
            let tail = tail.into_iter().rev().collect::<Vec<_>>().join("\n");
            format!(" Last log lines:\n{tail}")
        }
        _ => String::new(),
    }
}

/// Stop hsd. Kills the child we spawned (if any) AND asks any reachable node to
/// shut down over RPC — so the app can stop a node it adopted or that the user
/// started outside the app, not just one from this session.
// child.kill() / child.wait() are OS process operations; the RPC stop() and
// audit-log paths are unit-tested (mockito), and the kill-the-spawned-child
// path is covered by the fake-hsd integration tests
// (tests/node_lifecycle_tests.rs).
#[tauri::command]
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn stop_hsd(state: State<'_, AppState>) -> Result<(), AppError> {
    // The active wallet's network's own node, and only that (spec 2026-10-24
    // R7, R8). With no active profile there is no network and nothing to stop.
    let Some(network) = active_profile_network_opt(&state) else {
        return Ok(());
    };
    // This session's child, or the node an earlier session left (R6).
    if crate::commands::local_node::stop_own_node(&state, network)
        == crate::commands::local_node::Stopped::NoOwnNode
        && probe_node(&state).await.is_some()
    {
        // A node answers, but Namehold did not start it: never stopped.
        return Err(AppError::InvalidInput(OUTSIDE_NODE_NOT_STOPPED.to_string()));
    }
    // Mark the node as offline. The backend probe loop will confirm in ~5s,
    // but we set it immediately so the tray + UI flip right away.
    state
        .node_rpc_alive
        .store(false, std::sync::atomic::Ordering::Relaxed);
    // A stop ends what the last start had to say: an autostart refused
    // because this node already ran would otherwise read as the stopped
    // node's last error (seen on Windows 2026-12-10).
    crate::commands::local_node::note_start_result(network, None);
    crate::commands::local_node::note_stopped(network, true);

    let db = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
    db.execute(
        "INSERT INTO audit_log (action, detail) VALUES ('stop_hsd', ?1)",
        [serde_json::json!({ "network": network.as_str() }).to_string()],
    )?;
    Ok(())
}

/// The network whose local node activating `profile_id` starts (spec
/// 2026-10-24 R4): the profile's own network, when its chain source is a
/// local node and that network starts its node on its own. A remote node or
/// an explorer starts nothing.
pub(crate) fn node_to_start_on_activation(
    conn: &rusqlite::Connection,
    profile_id: &str,
) -> Result<Option<Network>, AppError> {
    let cfg =
        crate::noncustodial::node_config::effective_node_config_for_profile(conn, profile_id)?;
    let network = db::queries::get_wallet_profile(conn, profile_id)?
        .and_then(|p| Network::from_str_opt(&p.network));
    let settings = db::queries::get_settings(conn)?;
    Ok(network
        .filter(|n| cfg.local_node && crate::noncustodial::rpc::autostart_hsd_for(&settings, *n)))
}

/// One look at the active wallet for the autostart loop (spec 2026-10-24 R4):
/// when it differs from `last` (the first look, at app start, always does),
/// the network whose node to start, per [`node_to_start_on_activation`].
/// Acts on a change only, so a node the user stopped is not started again,
/// and starting it never stops another network's node (R5). A profile that
/// cannot be read starts nothing and is looked at again on the next change.
pub(crate) fn autostart_on_profile_change(
    conn: &rusqlite::Connection,
    last: &mut Option<String>,
) -> Option<Network> {
    // An unreadable active profile is no change to act on: the next look,
    // a second later, reads it again.
    let active = db::queries::get_active_profile_id(conn).ok()?;
    if last.as_deref() == Some(active.as_str()) {
        return None;
    }
    *last = Some(active.clone());
    if active.is_empty() {
        return None;
    }
    // Best-effort: this decides a background start, and a profile that does
    // not resolve has its own error on the screens that read it.
    node_to_start_on_activation(conn, &active).ok().flatten()
}

/// The background start the autostart loop asked for `network` (spec
/// 2026-10-24 R4). `start_hsd` starts the active wallet's network, so when the
/// wallet moved to another network before this ran, the start is dropped
/// (`Ok(None)`): the loop's next look handles the new wallet, and a network
/// whose autostart is off is never started on another network's behalf.
pub(crate) async fn autostart_network_node(
    state: State<'_, AppState>,
    network: Network,
) -> Result<Option<serde_json::Value>, AppError> {
    if active_profile_network_opt(&state) != Some(network) {
        return Ok(None);
    }
    start_hsd(state).await.map(Some)
}

/// The stuck-node watchdog: restart the active wallet's own node when it has
/// answered nothing for longer than [`NODE_START_GRACE`] and its network
/// starts its node on its own. `Ok(true)` when a restart was made.
///
/// Seen 2026-11-23: the disk holding the chain dropped for six seconds, hsd
/// threw on its revoked files and hung in its own exit for two days, process
/// and port alive, answering nothing. Such a node never comes back by itself,
/// and SIGTERM may not end it: a node still there after the stop wait is
/// sent SIGKILL. A node the user stopped is no own node, so it is never
/// started here; a network whose autostart is off is left to the user.
pub(crate) async fn restart_stuck_own_node(state: State<'_, AppState>) -> Result<bool, AppError> {
    use crate::commands::local_node as ln;
    let Some(network) = active_profile_network_opt(&state) else {
        return Ok(false);
    };
    let Some(pid) = ln::own_node_process_id(&state, network) else {
        return Ok(false);
    };
    let autostart = {
        let db = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
        crate::noncustodial::rpc::autostart_hsd_for(&db::queries::get_settings(&db)?, network)
    };
    if !autostart || ln::own_node_may_still_be_starting(&state, network) {
        return Ok(false);
    }
    // The caller's probe may be seconds old: never end a node that answers.
    if probe_node(&state).await.is_some() {
        note_active_own_node_answered(&state);
        return Ok(false);
    }
    let silent_secs = ln::own_node_silence(&state, network).map(|d| d.as_secs());
    eprintln!(
        "hsd watchdog: the {} node (pid {pid}) has not answered for {silent_secs:?}s; restarting it",
        network.as_str()
    );
    {
        let db = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
        db.execute(
            "INSERT INTO audit_log (action, detail) VALUES ('restart_stuck_hsd', ?1)",
            [serde_json::json!({
                "network": network.as_str(),
                "pid": pid,
                "silent_secs": silent_secs,
            })
            .to_string()],
        )?;
    }
    ln::stop_own_node(&state, network);
    if !ln::until_no_own_node(&state, network).await {
        ln::kill_hard(pid);
        if !ln::until_no_own_node(&state, network).await {
            return Err(AppError::Other(format!(
                "The {} node (pid {pid}) does not answer and could not be ended.",
                network.display_name()
            )));
        }
    }
    state
        .node_rpc_alive
        .store(false, std::sync::atomic::Ordering::Relaxed);
    start_hsd(state).await?;
    Ok(true)
}

/// The exited-node watchdog: start the active wallet's own node again when
/// this session's node exited on its own and the network starts its node on
/// its own. At most [`EXIT_RESTARTS_MAX`](crate::commands::local_node::EXIT_RESTARTS_MAX)
/// times in thirty minutes, so a node that dies at once leaves its start
/// error for the user instead of spinning. `Ok(true)` when a start was made.
/// A node an earlier session left is not covered: its pid record cannot tell
/// an exit from a stop.
pub(crate) async fn restart_exited_own_node(state: State<'_, AppState>) -> Result<bool, AppError> {
    use crate::commands::local_node as ln;
    let Some(network) = active_profile_network_opt(&state) else {
        return Ok(false);
    };
    // Reaps a child that exited, which records the exit.
    if ln::own_node(&state, network).is_some() {
        return Ok(false);
    }
    // Taken first, so an exit not acted on (autostart off) is dropped rather
    // than kept for a later look.
    let due = ln::take_exit_restart(network);
    let autostart = {
        let db = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
        crate::noncustodial::rpc::autostart_hsd_for(&db::queries::get_settings(&db)?, network)
    };
    if !autostart {
        return Ok(false);
    }
    match due {
        None => return Ok(false),
        Some(false) => {
            eprintln!(
                "hsd watchdog: the {} node keeps exiting; leaving it to the user",
                network.as_str()
            );
            return Ok(false);
        }
        Some(true) => {}
    }
    // Something else may answer on the port by now: never start over it.
    if probe_node(&state).await.is_some() {
        return Ok(false);
    }
    {
        let db = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
        db.execute(
            "INSERT INTO audit_log (action, detail) VALUES ('restart_exited_hsd', ?1)",
            [serde_json::json!({ "network": network.as_str() }).to_string()],
        )?;
    }
    start_hsd(state).await?;
    Ok(true)
}

/// What quit does with the app's own nodes (spec 2026-10-24 R9), by one rule
/// for every network. With background sync on, every own node is left
/// running for the daemon, which syncs every profile, and keeps its pid file
/// so the next session still knows it (R6). With it off, every own node is
/// stopped: this session's children, and the nodes earlier sessions left,
/// found by their pid files. A node Namehold did not start is never touched
/// (R7). Best-effort: quitting is never blocked by a node.
pub(crate) fn release_own_nodes_on_quit(state: &AppState, background_sync_on: bool) {
    if background_sync_on {
        // Dropping a handle leaves the process running.
        match state.hsd_children.lock() {
            Ok(mut guard) => guard.clear(),
            Err(poisoned) => poisoned.into_inner().clear(),
        }
        return;
    }
    for network in Network::ALL {
        crate::commands::local_node::stop_own_node(state, network);
    }
}

/// The on-disk chain artifacts to move aside for a re-sync, by network. Mainnet
/// stores them at the prefix root; other networks under a per-network subdir.
/// Pure (path computation only) so it's unit-testable.
pub(crate) fn chain_paths_for_network(data_dir: &str, network: Network) -> Vec<std::path::PathBuf> {
    let base = std::path::Path::new(data_dir);
    match network {
        Network::Main => ["blocks", "chain", "tree"]
            .iter()
            .map(|p| base.join(p))
            .collect(),
        Network::Testnet => vec![base.join("testnet")],
        Network::Regtest => vec![base.join("regtest")],
        Network::Simnet => vec![base.join("simnet")],
    }
}

/// Whether a directory looks like it already holds an hsd chain root — i.e. the
/// mainnet-style root layout hsd writes at a `--prefix` (`chain/` plus one of
/// `blocks/` or `tree/`). Used by the migration to honor "do nothing if we
/// already have": a scoped root that already has a chain is left untouched.
pub(crate) fn dir_has_chain_root(dir: &std::path::Path) -> bool {
    dir.join("chain").is_dir() && (dir.join("blocks").is_dir() || dir.join("tree").is_dir())
}

/// What the network-isolation migration should do for one network, decided
/// purely from three facts so it is unit-testable without a filesystem:
///   - `is_mainnet`: mainnet keeps the base root and is never migrated;
///   - `scoped_has_chain`: the scoped root already holds a chain → leave it;
///   - `legacy_subdir_has_chain`: hsd's native `<base>/<network>/<network>`
///     subdir (from a run that passed the bare base as prefix) holds a chain
///     that belongs at the scoped root.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PrefixMigration {
    /// Mainnet, or scoped root already populated: do nothing.
    None,
    /// Scoped root is empty; create it and let hsd sync fresh.
    CreateScopedRoot,
    /// Move a legacy native subdir up into the scoped root, then use it.
    AdoptLegacySubdir,
}

pub(crate) fn plan_network_migration(
    is_mainnet: bool,
    scoped_has_chain: bool,
    legacy_subdir_has_chain: bool,
) -> PrefixMigration {
    if is_mainnet || scoped_has_chain {
        // Mainnet is off-limits; a populated scoped root is "already have".
        return PrefixMigration::None;
    }
    if legacy_subdir_has_chain {
        PrefixMigration::AdoptLegacySubdir
    } else {
        PrefixMigration::CreateScopedRoot
    }
}

/// Apply [`plan_network_migration`] on disk. Idempotent and non-destructive:
/// it never deletes, never overwrites a populated scoped root, and never
/// touches mainnet data at the base root (the migration returns `None` for
/// mainnet before any IO). The broken case that motivated this — a mainnet
/// chain wrongly synced into a regtest prefix's *root* — is handled by simply
/// leaving that root alone and giving regtest its own `<base>/regtest` root.
pub(crate) fn migrate_network_prefix(
    state: &AppState,
    network: Network,
    scoped_dir: &str,
) -> Result<(), AppError> {
    // The un-scoped base the user configured (or the `~/.hsd` default).
    let base = resolve_configured_base(state)?;
    let scoped = std::path::Path::new(scoped_dir);
    // hsd's *native* per-network subdir when the bare base was passed as prefix:
    // `<base>/<network>/<network>`. (`<base>/<network>` is the scoped root; hsd
    // nests its own network subdir one level deeper.)
    let legacy_subdir = if matches!(network, Network::Main) {
        None
    } else {
        Some(
            std::path::Path::new(&base)
                .join(network.as_str())
                .join(network.as_str()),
        )
    };

    let plan = plan_network_migration(
        matches!(network, Network::Main),
        dir_has_chain_root(scoped),
        legacy_subdir.as_deref().is_some_and(dir_has_chain_root),
    );

    match plan {
        PrefixMigration::None => Ok(()),
        PrefixMigration::CreateScopedRoot => {
            create_owner_only_dir(scoped).map_err(|e| {
                AppError::Other(format!("cannot create data dir {scoped_dir}: {e}"))
            })?;
            Ok(())
        }
        PrefixMigration::AdoptLegacySubdir => {
            // Move the legacy native subdir's contents up one level into the
            // scoped root. Only reached when the scoped root has no chain, so
            // there is nothing to clobber.
            let from = legacy_subdir.expect("AdoptLegacySubdir implies a non-mainnet subdir");
            create_owner_only_dir(scoped).map_err(|e| {
                AppError::Other(format!("cannot create data dir {scoped_dir}: {e}"))
            })?;
            for entry in std::fs::read_dir(&from)
                .map_err(|e| AppError::Other(format!("cannot read {}: {e}", from.display())))?
            {
                let entry =
                    entry.map_err(|e| AppError::Other(format!("cannot read entry: {e}")))?;
                let dest = scoped.join(entry.file_name());
                if dest.exists() {
                    // Never overwrite; a partially-migrated layout keeps what it has.
                    continue;
                }
                std::fs::rename(entry.path(), &dest).map_err(|e| {
                    AppError::Other(format!(
                        "cannot move {} → {}: {e}",
                        entry.path().display(),
                        dest.display()
                    ))
                })?;
            }
            Ok(())
        }
    }
}

/// Verify that a probed node's reported chain matches the active profile's
/// network. Returns `Ok(())` when they agree or when the node did not report
/// its chain (older hsd builds); returns a mismatch error otherwise.
///
/// This is the one guard that stops a regtest profile from ever treating a
/// mainnet node as its own — whether that node was adopted at the top of
/// [`start_hsd`] or was accidentally launched with the wrong network flag.
/// String comparison via [`network_name_matches`] tolerates the
/// `"main"` ↔ `"mainnet"` spelling difference between hsd's
/// `getblockchaininfo.chain` and the wallet profile schema.
pub(crate) fn guard_probe_network(
    profile_network: Network,
    probed_chain: Option<&str>,
) -> Result<(), AppError> {
    let reported = match probed_chain {
        Some(c) if !c.is_empty() => c,
        // Old hsd builds don't populate `chain` — same "None skips" rule as the
        // read gate: we cannot validate, so we don't refuse. The user still gets
        // a chance to notice via node_status once a modern hsd answers.
        _ => return Ok(()),
    };
    if crate::noncustodial::network::network_name_matches(profile_network.as_str(), reported) {
        return Ok(());
    }
    Err(AppError::Other(format!(
        "node network mismatch: active profile is {profile}, but the node on this port \
         reports chain {reported}. Refusing to use it — a wallet talking to the wrong \
         chain would treat unrelated coins as its own. Stop the other node (or point \
         the profile at its correct RPC port) and try again.",
        profile = profile_network.as_str(),
    )))
}

/// One-click recovery for an index/flag mismatch: stop the managed node, move the
/// current chain data to a timestamped backup under the data dir, then start hsd
/// fresh so it re-syncs with the wallet's required indexes. The backup is
/// reversible (the wallet/key/conf are left in place); reads stay node-free.
// child.kill(), std::fs::rename() of chain data, and the subsequent start_hsd
// spawn require a real hsd + filesystem — covered by the fake-hsd integration
// tests in tests/node_lifecycle_tests.rs.
#[tauri::command]
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn resync_hsd_chain(state: State<'_, AppState>) -> Result<serde_json::Value, AppError> {
    // Resolved once and refused when unknown. This command moves chain data
    // out of the way, so a guess of mainnet would back up — and then re-sync
    // over — a directory belonging to a network the user is not on. Reading the
    // network and the data dir separately also let the two disagree, with the
    // backup aimed at whichever answer came first; the stop below acts on the
    // same network, so a wallet switch meanwhile cannot move another
    // network's chain from under its running node.
    let network =
        crate::commands::active_profile::active_profile_network_opt(&state).ok_or_else(|| {
            AppError::InvalidInput(
                "no active wallet profile, so there is no chain to re-sync — create or select a \
                 wallet first"
                    .to_string(),
            )
        })?;
    let data_dir = resolve_data_dir_for_network(&state, network)?;

    // 1. Only an own node's chain is moved aside (spec 2026-10-24 R7): stop
    // it first, this session's child or one an earlier session left, and
    // wait until it is gone; a node Namehold did not start is refused before
    // any file is touched.
    use crate::commands::local_node::{stop_own_node, until_no_own_node, Stopped};
    match stop_own_node(&state, network) {
        Stopped::NoOwnNode => {
            if probe_node(&state).await.is_some() {
                return Err(AppError::InvalidInput(OUTSIDE_NODE_NOT_STOPPED.to_string()));
            }
        }
        Stopped::Child => {}
        Stopped::Signalled => {
            if !until_no_own_node(&state, network).await {
                return Err(AppError::Other(format!(
                    "The {} node is still shutting down; its chain is left in place. Try the \
                     re-sync again in a moment.",
                    network.display_name()
                )));
            }
        }
    }

    // 2. Move existing chain artifacts into a timestamped backup dir.
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let backup = std::path::Path::new(&data_dir).join(format!("_noindex-backup-{ts}"));
    std::fs::create_dir_all(&backup)
        .map_err(|e| AppError::Other(format!("cannot create backup dir: {e}")))?;
    let mut moved = Vec::new();
    for p in chain_paths_for_network(&data_dir, network) {
        if p.exists() {
            let name = p
                .file_name()
                .ok_or_else(|| AppError::Other("bad chain path".into()))?;
            std::fs::rename(&p, backup.join(name))
                .map_err(|e| AppError::Other(format!("cannot move {}: {e}", p.display())))?;
            moved.push(p.display().to_string());
        }
    }
    {
        let db = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
        db.execute(
            "INSERT INTO audit_log (action, detail) VALUES ('resync_hsd_chain', ?1)",
            [serde_json::json!({
                "backup": backup.display().to_string(),
                "moved": moved,
            })
            .to_string()],
        )?;
    }

    // 3. Start hsd fresh — it re-syncs with the required indexes.
    start_hsd(state).await
}

// --- Remote-node connectivity check ----------------------------------------

/// Result of a one-shot `getblockchaininfo`-style probe against a candidate
/// node RPC. Returned by [`check_node_connection`] and rendered by the
/// onboarding / Settings UI so a user can validate a remote-node URL before
/// committing it as `chain_source = "remote_node"`.
#[derive(Debug, serde::Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NodeConnectionCheck {
    /// True if the endpoint answered a `getblockchaininfo` call.
    pub reachable: bool,
    /// Best chain height as reported by the node (`blocks`).
    pub height: Option<i64>,
    /// Peers' best header height, when the node exposes it.
    pub headers: Option<i64>,
    /// True when the node is at the chain tip per `chain_synced`: applied
    /// blocks have caught up to the best header, with `verificationprogress`
    /// only corroborating (unknown → false for a first-contact probe). The UI
    /// uses it to say "connected, but still syncing".
    pub synced: bool,
    /// Network reported by the node: "main" / "testnet" / "regtest" / "simnet".
    pub network: Option<String>,
    /// `Some(false)` when the node reports a chain that doesn't match the
    /// active wallet profile's network (e.g. a testnet node answering for a
    /// mainnet wallet). Such a node is refused throughout: reads do not treat
    /// it as authoritative, `sync_wallet_state` will not seed the cache from
    /// it, `get_write_capability` reports it as unable to send, and
    /// `broadcast_tx_draft` refuses to hand it a signed transaction.
    /// `None` when there is nothing to compare against: no active profile
    /// yet (onboarding), or the node didn't report `chain`.
    pub network_matches: Option<bool>,
    /// Non-empty human-readable reason when `reachable` is false.
    pub error: Option<String>,
}

/// Testable core of [`check_node_connection`]. Given a probe client and the
/// active profile's expected network (if any), returns the same
/// [`NodeConnectionCheck`] the Tauri command surfaces. Split out so unit
/// tests can inject a mock `NodeRpc` without a live server.
pub(crate) async fn check_node_connection_with_client(
    client: &dyn crate::noncustodial::node_rpc::NodeRpc,
    expected_network: Option<&str>,
) -> NodeConnectionCheck {
    match client.get_blockchain_info().await {
        Ok(info) => {
            // Same rule as the read gate: `None` when either side is unknown
            // (no profile yet — onboarding — or a node that doesn't report
            // `chain`) means "can't validate", not mismatch.
            let network_matches = crate::noncustodial::network::network_check(
                expected_network,
                info.chain.as_deref(),
            );
            NodeConnectionCheck {
                reachable: true,
                height: Some(info.blocks),
                headers: info.headers,
                // Unknown remote node with no sync metadata: "answering, but sync
                // unknown" is reported as not synced rather than synced.
                synced: info.is_synced(/* assume_when_unknown */ false),
                network: info.chain,
                network_matches,
                error: None,
            }
        }
        Err(e) => NodeConnectionCheck {
            reachable: false,
            height: None,
            headers: None,
            synced: false,
            network: None,
            network_matches: None,
            error: Some(e.to_string()),
        },
    }
}

/// Pick the API key for a connectivity probe.
///
/// An explicit, non-blank key from the form always wins. Without one, the
/// stored `node_rpc_api_key` (or the hsd.conf fallback via
/// `resolve_node_api_key`) is reused ONLY when the probed URL is the saved
/// `node_rpc_url` — the Settings API-key field is write-only, so "Test
/// connection" against the saved node would otherwise always fail auth. Any
/// other URL gets no key, generated keys included: the stored secret must never
/// be sent to an endpoint the user just typed.
pub(crate) fn resolve_probe_api_key(
    url: &str,
    explicit: Option<&str>,
    settings: &std::collections::HashMap<String, String>,
) -> String {
    if let Some(key) = explicit.map(str::trim).filter(|k| !k.is_empty()) {
        return key.to_string();
    }
    let normalize = |u: &str| u.trim().trim_end_matches('/').to_string();
    let saved = settings
        .get("node_rpc_url")
        .map(|s| normalize(s))
        .unwrap_or_default();
    if !saved.is_empty() && saved == normalize(url) {
        return crate::noncustodial::rpc::resolve_node_api_key_for_url(settings, url);
    }
    String::new()
}

/// Probe a candidate node RPC URL without persisting anything. Powers the
/// "Test connection" button in the onboarding "How do you want to connect?"
/// step and in Settings, so a user can validate a remote hsd RPC before
/// switching `chain_source` to `remote_node`.
///
/// The `RemoteNode` chain source is used for the probe so the plaintext-key /
/// loopback guards in `NodeRpcClient::try_new` apply — an attempt to send an
/// API key over plaintext HTTP to a non-loopback host is rejected up-front
/// instead of leaking the key.
///
/// When an active wallet profile exists, the node's reported network is also
/// compared against the profile's (`network_matches`); during onboarding there
/// is no profile yet, so that check is skipped — the same None-skips rule the
/// read gate uses. Unlike the read gate, a DB error while loading the profile
/// is returned to the caller here rather than degrading to "nothing to compare".
#[tauri::command]
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn check_node_connection(
    state: State<'_, AppState>,
    url: String,
    api_key: Option<String>,
    expected_network: Option<String>,
) -> Result<NodeConnectionCheck, AppError> {
    let url = url.trim();
    if url.is_empty() {
        return Err(AppError::InvalidInput(
            "node RPC URL is required".to_string(),
        ));
    }
    // Resolve the key AND the expected network inside a block so the DB lock
    // is released before the network round-trip below.
    let (key, expected_network) = {
        let conn = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
        let settings = db::queries::get_settings(&conn)?;
        let key = resolve_probe_api_key(url, api_key.as_deref(), &settings);
        // G1: caller-supplied `expected_network` wins (onboarding has no
        // profile yet, so the network the user just picked in the UI is the
        // only truth). Otherwise fall back to the active profile's stored
        // network. A DB error on the fallback is a real failure the user must
        // see, not a silent skip of the network check — `?` turns it into
        // AppError::Db.
        let expected = match expected_network
            .as_ref()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            Some(explicit) => Some(explicit.to_string()),
            None => db::queries::get_active_profile_network(&conn)?,
        };
        (key, expected)
    };
    // `try_new` enforces the plaintext-key / non-loopback guard. Any failure
    // there is a configuration error, not a connectivity error, and is
    // returned distinctly so the UI can say "fix your URL/key first".
    let client = NodeRpcClient::try_new(url, &key, ChainSource::RemoteNode)?;
    Ok(check_node_connection_with_client(&client, expected_network.as_deref()).await)
}
