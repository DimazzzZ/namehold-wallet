//! The trust-root settings' pure parts that `protected_settings_tests` does
//! not reach through the command: how the secure window words a row, and the
//! validation of a key or a data directory the command never forwards.

use std::collections::HashMap;

#[cfg(unix)]
use crate::protected_settings::validate_hsd_prefix;
use crate::protected_settings::{
    confirmation_rows, validate_hsd_path, validate_value, PlannedChange,
};

fn change(key: &str, old: &str, new: &str) -> PlannedChange {
    PlannedChange {
        key: key.into(),
        old: old.into(),
        new: new.into(),
    }
}

/// The (label, value) rows the secure window shows for `changes`.
fn rows(changes: &[PlannedChange]) -> Vec<(String, String)> {
    let v = confirmation_rows(changes, &HashMap::new());
    assert_eq!(v["confirmLabel"], "Save settings");
    v["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["label"].as_str().unwrap().to_owned(),
                r["value"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

#[test]
fn an_empty_value_is_shown_in_words_for_each_key() {
    let shown = rows(&[
        change("signer_session_timeout_seconds", "", "600"),
        change("node_rpc_url", "", "https://node.example"),
        change("explorer_fallback_url.main", "", "https://api.hnsfans.com"),
        change("some_other_key", "", "x"),
    ]);
    assert_eq!(
        shown,
        vec![
            (
                "Signer session timeout".to_owned(),
                "the default (900 s) → 600 s".to_owned()
            ),
            (
                "Node RPC URL".to_owned(),
                "the default node → https://node.example".to_owned()
            ),
            (
                "Explorer fallback URL (mainnet)".to_owned(),
                "none → https://api.hnsfans.com".to_owned()
            ),
            // A key without a label of its own is shown as itself.
            ("some_other_key".to_owned(), "(empty) → x".to_owned()),
        ]
    );
}

#[test]
fn a_chain_source_is_shown_by_its_name() {
    assert_eq!(
        rows(&[change("chain_source", "local_node", "explorer")]),
        vec![(
            "Chain source".to_owned(),
            "local node → explorer (read-only)".to_owned()
        )]
    );
    assert_eq!(
        rows(&[change("chain_source", "explorer", "remote_node")])[0].1,
        "explorer (read-only) → remote node"
    );
}

#[test]
fn a_key_that_is_not_a_connection_setting_has_no_valid_value() {
    let e = validate_value("close_to_tray", "true").unwrap_err();
    assert!(
        e.to_string()
            .contains("setting 'close_to_tray' is not a connection setting"),
        "{e}"
    );
}

/// A data directory under a regular file cannot be looked up (ENOTDIR, not
/// "not found"), so it is refused rather than taken as one to create.
#[cfg(unix)]
#[test]
fn an_hsd_data_directory_under_a_file_is_refused() {
    let dir = std::env::temp_dir().join(format!(
        "namehold-prefix-under-file-{}-{}",
        std::process::id(),
        crate::noncustodial::exchange::relay_msg::random_hex16()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("file");
    std::fs::write(&file, b"x").unwrap();
    let under = file.join("hsd");
    let e = validate_hsd_prefix(under.to_str().unwrap()).unwrap_err();
    assert!(e.to_string().contains("cannot be used"), "{e}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_node_mode_row_names_mainnet_and_the_app_wide_mode() {
    assert_eq!(
        rows(&[
            change("node_mode.main", "full", "spv"),
            change("node_mode", "spv", "full"),
            change("hsd_prefix", "", "/srv/hsd"),
        ]),
        vec![
            (
                "Node mode (mainnet)".to_owned(),
                "full node → SPV (headers only)".to_owned()
            ),
            (
                "Node mode".to_owned(),
                "SPV (headers only) → full node".to_owned()
            ),
            (
                "hsd data directory".to_owned(),
                "hsd's default (~/.hsd) → /srv/hsd".to_owned()
            ),
        ]
    );
}

/// The key warning compares hosts. A stored node URL with no host counts as
/// another host (the key does move), and a new one with no host names no
/// host to warn about.
#[test]
fn a_node_url_without_a_host_is_handled_by_the_key_warning() {
    let stored = HashMap::from([
        ("node_rpc_url".to_owned(), "not a url".to_owned()),
        ("node_rpc_api_key".to_owned(), "stored-key".to_owned()),
    ]);
    let v = confirmation_rows(
        &[change("node_rpc_url", "not a url", "https://node.example")],
        &stored,
    );
    let rows = v["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{v}");
    assert_eq!(
        rows[1]["value"],
        "Your node API key will be sent to node.example."
    );

    let v = confirmation_rows(
        &[change("node_rpc_url", "not a url", "still not a url")],
        &stored,
    );
    assert_eq!(v["rows"].as_array().unwrap().len(), 1, "{v}");
}

#[test]
fn an_hsd_program_on_a_network_share_is_refused_before_it_is_looked_up() {
    let e = validate_hsd_path("//fileserver/share/hsd").unwrap_err();
    assert!(e.to_string().contains("is a network path"), "{e}");
}

/// A wallet with no node URL stored talks to the built-in default, this
/// machine: pointing it at another host sends the stored key there (warned),
/// another port of this machine does not.
#[test]
fn without_a_stored_node_url_the_key_warning_starts_from_this_machine() {
    let stored = HashMap::from([("node_rpc_api_key".to_owned(), "stored-key".to_owned())]);
    let v = confirmation_rows(
        &[change("node_rpc_url", "", "https://node.example")],
        &stored,
    );
    let rows = v["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{v}");
    assert_eq!(
        rows[1]["value"],
        "Your node API key will be sent to node.example."
    );

    let v = confirmation_rows(
        &[change("node_rpc_url", "", "http://127.0.0.1:5000")],
        &stored,
    );
    assert_eq!(v["rows"].as_array().unwrap().len(), 1, "{v}");
}

/// The exchange in light mode is a trust-root setting (spec 2026-12-08 R1):
/// off unless set, on or off and nothing else, and named in the window.
#[test]
fn the_exchange_in_light_mode_is_a_protected_switch_that_is_off_by_default() {
    use crate::protected_settings::{effective_value, plan_changes, SettingChange};
    assert!(crate::security::is_protected_setting("exchange_light_mode"));
    assert!(!crate::security::is_renderer_writable(
        "exchange_light_mode"
    ));
    assert_eq!(
        effective_value("exchange_light_mode", &HashMap::new()),
        "false"
    );
    assert!(validate_value("exchange_light_mode", "yes").is_err());
    let on = plan_changes(
        &[SettingChange {
            key: "exchange_light_mode".into(),
            value: "true".into(),
        }],
        &HashMap::new(),
    )
    .unwrap();
    assert_eq!(
        rows(&on),
        vec![(
            "Exchange in light mode (experimental)".to_owned(),
            "off → on".to_owned()
        )]
    );
    // Off is the default: asking for it changes nothing.
    let off = plan_changes(
        &[SettingChange {
            key: "exchange_light_mode".into(),
            value: "false".into(),
        }],
        &HashMap::new(),
    )
    .unwrap();
    assert!(off.is_empty());
}
