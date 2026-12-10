use crate::commands::node;
use crate::noncustodial::network::Network;
use tauri::Manager;

// --- pick_hsd_path tests ---

#[test]
fn test_pick_hsd_path_override_wins() {
    let result = node::pick_hsd_path(Some("/custom/hsd"), &[]);
    assert_eq!(result, Some("/custom/hsd".to_string()));
}

#[test]
fn test_pick_hsd_path_override_trimmed() {
    let result = node::pick_hsd_path(Some("  /custom/hsd  "), &[]);
    assert_eq!(result, Some("/custom/hsd".to_string()));
}

#[test]
fn test_pick_hsd_path_empty_override_skipped() {
    let result = node::pick_hsd_path(Some(""), &["/nonexistent".to_string()]);
    assert_eq!(result, None);
}

#[test]
fn test_pick_hsd_path_whitespace_override_skipped() {
    let result = node::pick_hsd_path(Some("   "), &[]);
    assert_eq!(result, None);
}

#[test]
fn test_pick_hsd_path_no_override_no_candidates() {
    let result = node::pick_hsd_path(None, &[]);
    assert_eq!(result, None);
}

#[test]
fn test_pick_hsd_path_no_match() {
    let result = node::pick_hsd_path(None, &["/nonexistent/path/hsd".to_string()]);
    assert_eq!(result, None);
}

/// Two paths that exist on any system: this test program and the temp folder.
fn two_existing_paths() -> (String, String) {
    (
        std::env::current_exe()
            .unwrap()
            .to_string_lossy()
            .into_owned(),
        std::env::temp_dir().to_string_lossy().into_owned(),
    )
}

#[test]
fn test_pick_hsd_path_matches_existing_candidate() {
    let (exists, _) = two_existing_paths();
    let result = node::pick_hsd_path(None, &["/nonexistent".to_string(), exists.clone()]);
    assert_eq!(result, Some(exists));
}

#[test]
fn test_pick_hsd_path_first_match_wins() {
    let (first, second) = two_existing_paths();
    assert_ne!(first, second);
    let result = node::pick_hsd_path(None, &[first.clone(), second]);
    assert_eq!(result, Some(first));
}

// --- chain_paths_for_network tests ---

#[test]
fn test_chain_paths_mainnet() {
    let paths = node::chain_paths_for_network("/data", Network::Main);
    assert_eq!(paths.len(), 3);
    assert_eq!(paths[0], std::path::Path::new("/data/blocks"));
    assert_eq!(paths[1], std::path::Path::new("/data/chain"));
    assert_eq!(paths[2], std::path::Path::new("/data/tree"));
}

#[test]
fn test_chain_paths_testnet() {
    let paths = node::chain_paths_for_network("/data", Network::Testnet);
    assert_eq!(paths, vec![std::path::Path::new("/data/testnet")]);
}

#[test]
fn test_chain_paths_regtest() {
    let paths = node::chain_paths_for_network("/data", Network::Regtest);
    assert_eq!(paths, vec![std::path::Path::new("/data/regtest")]);
}

#[test]
fn test_chain_paths_simnet() {
    let paths = node::chain_paths_for_network("/data", Network::Simnet);
    assert_eq!(paths, vec![std::path::Path::new("/data/simnet")]);
}

// --- node_start_error tests ---

#[test]
fn test_node_start_error_no_log() {
    let result = node::node_start_error("/nonexistent_dir_12345");
    assert!(result.is_none());
}

#[test]
fn test_node_start_error_empty_log() {
    let dir = std::env::temp_dir().join("namehold_test_empty_log");
    let _ = std::fs::create_dir_all(&dir);
    let log_path = dir.join("namehold-hsd.log");
    std::fs::write(&log_path, "").unwrap();
    let result = node::node_start_error(dir.to_str().unwrap());
    assert!(result.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_node_start_error_clean_log() {
    let dir = std::env::temp_dir().join("namehold_test_clean_log");
    let _ = std::fs::create_dir_all(&dir);
    let log_path = dir.join("namehold-hsd.log");
    std::fs::write(
        &log_path,
        "hsd started successfully\nlistening on port 12038\n",
    )
    .unwrap();
    let result = node::node_start_error(dir.to_str().unwrap());
    assert!(result.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_node_start_error_generic_error() {
    let dir = std::env::temp_dir().join("namehold_test_generic_err");
    let _ = std::fs::create_dir_all(&dir);
    let log_path = dir.join("namehold-hsd.log");
    std::fs::write(&log_path, "Error: port 12038 already in use\n").unwrap();
    let result = node::node_start_error(dir.to_str().unwrap());
    assert!(result.is_some());
    let (msg, mismatch) = result.unwrap();
    assert!(!mismatch);
    assert!(msg.contains("hsd failed to start"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_node_start_error_index_mismatch() {
    let dir = std::env::temp_dir().join("namehold_test_idx_mismatch");
    let _ = std::fs::create_dir_all(&dir);
    let log_path = dir.join("namehold-hsd.log");
    std::fs::write(
        &log_path,
        "Error: Cannot retroactively enable indexing on an existing chain\n",
    )
    .unwrap();
    let result = node::node_start_error(dir.to_str().unwrap());
    assert!(result.is_some());
    let (msg, mismatch) = result.unwrap();
    assert!(mismatch);
    assert!(msg.contains("indexes don't match"));
    let _ = std::fs::remove_dir_all(&dir);
}

// --- read_log_tail tests ---

#[test]
fn test_read_log_tail_nonexistent() {
    let result = node::read_log_tail(std::path::Path::new("/nonexistent_12345/log"));
    assert_eq!(result, "");
}

#[test]
fn test_read_log_tail_with_content() {
    let dir = std::env::temp_dir().join("namehold_test_log_tail");
    let _ = std::fs::create_dir_all(&dir);
    let log_path = dir.join("test.log");
    std::fs::write(&log_path, "line1\nline2\nline3\n").unwrap();
    let result = node::read_log_tail(&log_path);
    assert!(result.contains("line1"));
    assert!(result.contains("line3"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_read_log_tail_empty_file() {
    let dir = std::env::temp_dir().join("namehold_test_log_empty");
    let _ = std::fs::create_dir_all(&dir);
    let log_path = dir.join("test.log");
    std::fs::write(&log_path, "").unwrap();
    let result = node::read_log_tail(&log_path);
    assert_eq!(result, "");
    let _ = std::fs::remove_dir_all(&dir);
}

// Note: resolve_data_dir, active_profile_network, is_running, configured_hsd_path
// are private fn — tested indirectly via the node_status command test below.

// --- guard_probe_network: the network guard that stops a profile from adopting
//     (or spawning into) a node on the wrong chain -----------------------------

#[test]
fn guard_probe_network_ok_when_chain_matches() {
    assert!(node::guard_probe_network(Network::Regtest, Some("regtest")).is_ok());
    assert!(node::guard_probe_network(Network::Testnet, Some("testnet")).is_ok());
    assert!(node::guard_probe_network(Network::Main, Some("main")).is_ok());
}

#[test]
fn guard_probe_network_tolerates_main_mainnet_spelling() {
    // hsd reports `getblockchaininfo.chain = "main"`; the profile schema stores
    // "mainnet". network_name_matches canonicalizes both, so this must pass.
    assert!(node::guard_probe_network(Network::Main, Some("mainnet")).is_ok());
}

#[test]
fn guard_probe_network_refuses_mainnet_node_for_regtest_profile() {
    // The exact failure that put a mainnet chain under a regtest prefix: a node
    // reporting "main" while the active profile is regtest must be refused.
    let err = node::guard_probe_network(Network::Regtest, Some("main")).unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("mismatch"),
        "expected mismatch message, got: {msg}"
    );
    assert!(
        msg.contains("regtest"),
        "should name the profile network: {msg}"
    );
    assert!(
        msg.contains("main"),
        "should name the reported chain: {msg}"
    );
}

#[test]
fn guard_probe_network_refuses_regtest_node_for_mainnet_profile() {
    assert!(node::guard_probe_network(Network::Main, Some("regtest")).is_err());
}

#[test]
fn guard_probe_network_skips_when_node_reports_no_chain() {
    // Old hsd builds don't populate `chain`: "None skips" — cannot validate, so
    // we do not refuse (same rule as the read gate and connection probe).
    assert!(node::guard_probe_network(Network::Regtest, None).is_ok());
    assert!(node::guard_probe_network(Network::Regtest, Some("")).is_ok());
}

// --- node_status command test (covers resolve_data_dir, active_profile_network,
//     is_running, configured_hsd_path, find_hsd_binary, get_hsd_version, probe_node) ---

#[tokio::test]
async fn test_node_status_command() {
    let state = crate::tests::command_helpers::create_test_state();
    let app = tauri::test::mock_builder()
        .manage(state)
        .build(tauri::test::mock_context(tauri::test::noop_assets()))
        .expect("mock app");
    // node_status will fail to probe the node (no hsd running) but should return
    // a valid JSON with the expected shape.
    let result = crate::commands::node::node_status(app.state()).await;
    assert!(result.is_ok());
    let val = result.unwrap();
    assert!(val.get("binary").is_some());
    assert!(val.get("data_dir").is_some());
    assert!(val.get("network").is_some());
    assert!(val.get("process_alive").is_some());
    assert!(val.get("connected").is_some());
    // No node running → not connected
    assert_eq!(val["connected"], serde_json::json!(false));
    assert_eq!(val["process_alive"], serde_json::json!(false));
    assert_eq!(val["read_source"], serde_json::json!("explorer"));
}

// --- Spec 2026-10-24 R4: which node a wallet's activation starts ---------

fn activation_db() -> rusqlite::Connection {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    crate::db::migrations::run(&conn).unwrap();
    crate::db::queries::insert_wallet_profile(
        &conn,
        "p1",
        "P",
        "watch_only_xpub",
        "regtest",
        "xpub",
        0,
        true,
    )
    .unwrap();
    conn
}

/// A local-node wallet starts its own network's node when that network
/// starts on its own; nothing else does.
#[test]
fn activating_a_local_node_wallet_names_its_networks_node() {
    let conn = activation_db();
    assert_eq!(
        node::node_to_start_on_activation(&conn, "p1").unwrap(),
        Some(Network::Regtest)
    );

    crate::db::queries::set_setting(&conn, "autostart_hsd.regtest", "false").unwrap();
    assert_eq!(
        node::node_to_start_on_activation(&conn, "p1").unwrap(),
        None,
        "autostart off"
    );
}

#[test]
fn activating_a_remote_node_or_explorer_wallet_names_no_node() {
    let conn = activation_db();
    for source in ["remote_node", "explorer"] {
        crate::db::queries::set_setting(&conn, "chain_source", source).unwrap();
        assert_eq!(
            node::node_to_start_on_activation(&conn, "p1").unwrap(),
            None,
            "{source}"
        );
    }
}

// --- hsd_command: what the started hsd is told ------------------------------

fn args_of(cmd: &std::process::Command) -> Vec<String> {
    cmd.get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect()
}

/// The api-key reaches hsd through its environment, never the command line:
/// `ps` shows another account the command line of every process until hsd
/// rewrites its title, and the environment to no one but the owner.
#[test]
fn hsd_command_puts_the_api_key_in_the_environment_not_on_the_command_line() {
    let cmd = node::hsd_command(
        "/bin/hsd",
        "/data",
        "  node-key  ",
        crate::noncustodial::rpc::NodeMode::Full,
        Network::Regtest,
    )
    .expect("a key was given");
    let args = args_of(&cmd);
    assert!(
        args.iter()
            .all(|a| !a.contains("api-key") && !a.contains("node-key")),
        "{args:?}"
    );
    let envs: Vec<(String, Option<String>)> = cmd
        .get_envs()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.map(|v| v.to_string_lossy().into_owned()),
            )
        })
        .collect();
    assert_eq!(
        envs,
        vec![(
            node::HSD_API_KEY_ENV.to_string(),
            Some("node-key".to_string())
        )],
        "the trimmed key, and nothing else, is set"
    );
    assert_eq!(node::HSD_API_KEY_ENV, "HSD_API_KEY");
    // hsd.conf or an inherited HSD_NO_AUTH cannot switch the key off: the
    // command line outranks both.
    assert!(args.contains(&"--no-auth=false".to_string()), "{args:?}");
    // Info, not hsd's default debug: no address paths or RPC parameters in
    // its logs.
    assert!(args.contains(&"--log-level=info".to_string()), "{args:?}");
    assert!(args.contains(&"--network=regtest".to_string()), "{args:?}");
    assert!(args.contains(&"--prefix=/data".to_string()), "{args:?}");
}

/// A fresh folder to lay a bundle out in, removed when dropped.
struct BundleDir(std::path::PathBuf);

impl BundleDir {
    fn new() -> BundleDir {
        static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("namehold-bundle-test-{}-{seq}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        BundleDir(dir)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for BundleDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn lay_out_bundle(root: &std::path::Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let script = node::bundle_script(root);
    std::fs::create_dir_all(script.parent().unwrap()).unwrap();
    std::fs::write(&script, "// hsd").unwrap();
    let node_exe = root.join(if cfg!(windows) { "node.exe" } else { "node" });
    std::fs::write(&node_exe, "").unwrap();
    (script, node_exe)
}

/// The app's bundle runs as the bundle's own Node.js on the bundle's start
/// script, and everything a started node is told follows the script.
#[test]
fn the_apps_bundle_runs_as_its_own_node_on_its_start_script() {
    let root = BundleDir::new();
    let (script, node_exe) = lay_out_bundle(root.path());
    let script_text = script.to_string_lossy().into_owned();
    let mut cmd = node::hsd_program_under(&script_text, Some(root.path()));
    assert_eq!(cmd.get_program(), node_exe.as_os_str());
    assert_eq!(args_of(&cmd), vec![script_text.clone()]);
    cmd.arg("--version");
    assert_eq!(args_of(&cmd), vec![script_text, "--version".to_string()]);
}

/// The full command of a started node from the app's bundle (spec 2026-12-08
/// R9): the bundle's Node.js, then the bundle's `bin/hsd`, then exactly the
/// arguments every started node gets, the api-key in the environment.
#[test]
fn the_bundled_command_is_node_then_bin_hsd_then_the_usual_arguments() {
    let root = BundleDir::new();
    let (script, node_exe) = lay_out_bundle(root.path());
    let script_text = script.to_string_lossy().into_owned();
    let usual = |mode| {
        args_of(
            &node::hsd_command_under(
                "/usr/local/bin/hsd",
                "/data",
                "key",
                mode,
                Network::Main,
                None,
            )
            .unwrap(),
        )
    };
    for mode in [
        crate::noncustodial::rpc::NodeMode::Full,
        crate::noncustodial::rpc::NodeMode::Spv,
    ] {
        let cmd = node::hsd_command_under(
            &script_text,
            "/data",
            "key",
            mode,
            Network::Main,
            Some(root.path()),
        )
        .unwrap();
        assert_eq!(cmd.get_program(), node_exe.as_os_str());
        let args = args_of(&cmd);
        assert_eq!(args[0], script_text);
        assert_eq!(args[1..].to_vec(), usual(mode));
        assert!(cmd
            .get_envs()
            .any(|(k, v)| k == "HSD_API_KEY" && v.is_some_and(|v| v == "key")));
    }
}

/// Only the app's own bundle is run through the Node.js beside it. A script
/// of the same shape in another folder (a configured path the user confirmed
/// as that file, or an install found on the system) runs as it is, whatever
/// executable sits next to it; so does the bundle without its Node.js, and
/// any other file of the bundle.
#[test]
fn a_program_outside_the_apps_bundle_runs_as_it_is() {
    let managed = BundleDir::new();
    let (script, node_exe) = lay_out_bundle(managed.path());
    let elsewhere = BundleDir::new();
    let (foreign, _foreign_node) = lay_out_bundle(elsewhere.path());

    let as_is = node::hsd_program_under(&foreign.to_string_lossy(), Some(managed.path()));
    assert_eq!(as_is.get_program(), foreign.as_os_str());
    assert_eq!(as_is.get_args().count(), 0);
    assert_eq!(node::bundle_node_for(&foreign, Some(managed.path())), None);
    // No bundle folder known: nothing is a bundle.
    assert_eq!(node::bundle_node_for(&script, None), None);
    // Another file of the bundle is not its start script.
    let other = script.with_file_name("spvnode");
    std::fs::write(&other, "// spv").unwrap();
    assert_eq!(node::bundle_node_for(&other, Some(managed.path())), None);
    assert_eq!(
        node::bundle_node_for(
            std::path::Path::new("/opt/homebrew/bin/hsd"),
            Some(managed.path())
        ),
        None
    );
    // The bundle itself, until its Node.js is gone.
    assert_eq!(
        node::bundle_node_for(&script, Some(managed.path())),
        Some(node_exe.clone())
    );
    std::fs::remove_file(&node_exe).unwrap();
    assert_eq!(node::bundle_node_for(&script, Some(managed.path())), None);
}

/// No key, no node: hsd turns authentication off by itself on a loopback
/// host when it has no key.
#[test]
fn hsd_command_refuses_to_start_a_node_without_an_api_key() {
    for key in ["", "   "] {
        let err = node::hsd_command(
            "/bin/hsd",
            "/data",
            key,
            crate::noncustodial::rpc::NodeMode::Spv,
            Network::Main,
        )
        .expect_err("no key");
        assert!(err.to_string().contains("without an api-key"), "{err}");
    }
}
