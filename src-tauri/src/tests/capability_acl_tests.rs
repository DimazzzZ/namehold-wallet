//! The main window's capability set, run through Tauri's real ACL.
//!
//! `mock_builder` + the app's own `app_context()` resolve the same
//! capability files the shipped app does (`capabilities/*.json`), and
//! `get_ipc_response` sends a command as the `main` window's webview would.
//! The command unit tests call commands as plain functions and mock the
//! frontend plugins, so neither sees a permission refusal.

use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{get_ipc_response, mock_builder, INVOKE_KEY};
use tauri::webview::InvokeRequest;
use tauri::{WebviewUrl, WebviewWindowBuilder};

fn main_window_call(cmd: &str, body: serde_json::Value) -> Result<serde_json::Value, String> {
    let app = mock_builder()
        .build(crate::app_context())
        .expect("mock app with the real capabilities");
    let window = WebviewWindowBuilder::new(&app, "main", WebviewUrl::default())
        .build()
        .expect("main window");
    get_ipc_response(
        &window,
        InvokeRequest {
            cmd: cmd.into(),
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: "tauri://localhost".parse().unwrap(),
            body: InvokeBody::Json(body),
            headers: Default::default(),
            invoke_key: INVOKE_KEY.to_string(),
        },
    )
    .map(|b| b.deserialize::<serde_json::Value>().unwrap())
    .map_err(|e| e.to_string())
}

/// The harness enforces the ACL: a permission the window has goes through.
#[test]
fn main_window_may_call_a_granted_plugin_command() {
    let version = main_window_call("plugin:app|version", serde_json::json!({}));
    assert!(version.is_ok(), "granted by core:default: {version:?}");
}

/// The fs route is unreachable: the app registers no fs plugin, so the command
/// is refused as an unknown plugin. This alone does not guard against the
/// plugin coming back with a grant; see `no_fs_plugin_and_no_fs_permission`.
#[test]
fn fs_write_route_is_unreachable_without_the_plugin() {
    let target = std::env::temp_dir().join(format!("namehold_acl_{}.txt", std::process::id()));
    let refused = main_window_call(
        "plugin:fs|write_text_file",
        serde_json::json!({ "path": target.to_string_lossy(), "data": "x" }),
    );
    let why = refused.expect_err("the fs plugin must be refused for the main window");
    assert!(
        why.contains("Plugin not found"),
        "unknown-plugin refusal expected, got: {why}"
    );
    assert!(!target.exists());
}

/// Permission identifiers a capability file lists that belong to the fs plugin.
/// An entry is a string or an object with an `identifier`.
fn fs_permissions(capability_json: &str) -> Vec<String> {
    let doc: serde_json::Value = serde_json::from_str(capability_json).expect("capability JSON");
    doc["permissions"]
        .as_array()
        .expect("permissions array")
        .iter()
        .filter_map(|p| p.as_str().or_else(|| p["identifier"].as_str()))
        .filter(|id| id.starts_with("fs:"))
        .map(str::to_string)
        .collect()
}

/// The bid backup holds secret nonces, so the main window must not write files
/// itself: it goes through `save_bid_backup`. No capability grants an `fs:`
/// permission (in a capability file or inline in a `tauri.conf*.json`), the
/// manifest has no direct tauri-plugin-fs dependency, `package.json` has no
/// `@tauri-apps/plugin-fs`, the app config has no `plugins.fs` and the app
/// never registers the plugin. The refusal test above rests on the plugin
/// being absent, so this is the guard against it coming back.
#[test]
fn no_fs_plugin_and_no_fs_permission() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut seen = 0;
    for entry in std::fs::read_dir(root.join("capabilities")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "json") {
            seen += 1;
            let granted = fs_permissions(&std::fs::read_to_string(&path).unwrap());
            assert!(granted.is_empty(), "{path:?} grants {granted:?}");
        }
    }
    assert!(seen >= 2, "capability files not found");
    let manifest = std::fs::read_to_string(root.join("Cargo.toml")).unwrap();
    assert!(
        !manifest.contains("tauri-plugin-fs"),
        "Cargo.toml depends on tauri-plugin-fs"
    );
    let lib = std::fs::read_to_string(root.join("src/lib.rs")).unwrap();
    assert!(
        !lib.contains("tauri_plugin_fs"),
        "lib.rs registers the fs plugin"
    );
    // The webview side: the plugin's JS bindings would be the first half of
    // bringing it back.
    let package = std::fs::read_to_string(root.join("../package.json")).unwrap();
    assert!(
        !package.contains("@tauri-apps/plugin-fs"),
        "package.json depends on @tauri-apps/plugin-fs"
    );
    // A capability can also be written inline in the app config
    // (`app.security.capabilities`), and the plugin configured there.
    let mut confs = 0;
    for entry in std::fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        let file = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if file.starts_with("tauri.conf") && file.ends_with(".json") {
            confs += 1;
            let granted = inline_fs_grants(&std::fs::read_to_string(&path).unwrap());
            assert!(granted.is_empty(), "{path:?} grants {granted:?}");
        }
    }
    assert!(confs >= 1, "tauri.conf.json not found");
}

/// What an app config (`tauri.conf*.json`) grants of the fs plugin: the `fs:`
/// permissions of every capability written inline in
/// `app.security.capabilities` (an identifier string there names a file the
/// loop above already reads), and a `plugins.fs` section, reported as
/// `plugins.fs`.
fn inline_fs_grants(conf_json: &str) -> Vec<String> {
    let doc: serde_json::Value = serde_json::from_str(conf_json).expect("tauri config JSON");
    let mut granted: Vec<String> = doc["app"]["security"]["capabilities"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c.is_object())
        .flat_map(|c| fs_permissions(&c.to_string()))
        .collect();
    if doc["plugins"].get("fs").is_some() {
        granted.push("plugins.fs".into());
    }
    granted
}

#[test]
fn inline_fs_grant_check_sees_an_inline_capability_and_the_plugin_config() {
    let conf = r#"{"app": {"security": {"capabilities": ["default",
        {"identifier": "inline", "windows": ["main"], "permissions": ["core:default", "fs:default"]}]}},
        "plugins": {"fs": {"requireLiteralLeadingDot": false}, "updater": {}}}"#;
    assert_eq!(inline_fs_grants(conf), vec!["fs:default", "plugins.fs"]);
    assert!(
        inline_fs_grants(r#"{"app": {"security": {"csp": "x"}}, "plugins": {"updater": {}}}"#)
            .is_empty()
    );
}

#[test]
fn fs_permission_check_sees_string_and_object_grants() {
    let json = r#"{"permissions": ["core:default", "fs:allow-write-text-file",
        {"identifier": "fs:allow-write-file", "allow": []}, {"identifier": "dialog:default"}]}"#;
    assert_eq!(
        fs_permissions(json),
        vec!["fs:allow-write-text-file", "fs:allow-write-file"]
    );
    assert!(fs_permissions(r#"{"permissions": ["core:default"]}"#).is_empty());
}

/// [`main_window_call`] with the opener plugin registered, as the app does.
fn main_window_call_with_opener(
    cmd: &str,
    body: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let app = mock_builder()
        .plugin(tauri_plugin_opener::init())
        .build(crate::app_context())
        .expect("mock app with the real capabilities");
    let window = WebviewWindowBuilder::new(&app, "main", WebviewUrl::default())
        .build()
        .expect("main window");
    get_ipc_response(
        &window,
        InvokeRequest {
            cmd: cmd.into(),
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: "tauri://localhost".parse().unwrap(),
            body: InvokeBody::Json(body),
            headers: Default::default(),
            invoke_key: INVOKE_KEY.to_string(),
        },
    )
    .map(|b| b.deserialize::<serde_json::Value>().unwrap())
    .map_err(|e| e.to_string())
}

/// A page that runs script in the main window could otherwise hand any URL
/// to the system browser, with the wallet's xpubs or names in its query, or
/// make it send a request to a node on a loopback port. The opener takes only
/// the hosts the app links to, and does not show files.
#[test]
fn the_opener_refuses_urls_outside_the_apps_own_links() {
    for url in [
        "https://evil.example/?xpub=x",
        "http://evil.example/",
        "http://127.0.0.1:12037/",
        "mailto:someone@example.com",
        "https://shakeshift.com.evil.example/",
        "https://github.com/someone-else/repo",
    ] {
        let refused = main_window_call_with_opener(
            "plugin:opener|open_url",
            serde_json::json!({ "url": url }),
        );
        let why = refused.expect_err(&format!("{url} was handed to the system browser"));
        assert!(
            why.contains("Not allowed to open url"),
            "the scope must refuse {url}, got: {why}"
        );
    }
    let reveal = main_window_call_with_opener(
        "plugin:opener|reveal_item_in_dir",
        serde_json::json!({ "paths": [std::env::temp_dir()] }),
    );
    let why = reveal.expect_err("reveal_item_in_dir is granted");
    assert!(
        why.contains("not allowed"),
        "ACL refusal expected, got: {why}"
    );
}

/// The opener's grant is exactly this list of https hosts: a new link host
/// is added here on purpose, never by a default set coming back.
#[test]
fn the_opener_grant_is_the_pinned_host_list() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let doc: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(root.join("capabilities/default.json")).unwrap(),
    )
    .unwrap();
    let perms = doc["permissions"].as_array().unwrap();
    let opener: Vec<&serde_json::Value> = perms
        .iter()
        .filter(|p| {
            p.as_str()
                .or_else(|| p["identifier"].as_str())
                .is_some_and(|id| id.starts_with("opener:"))
        })
        .collect();
    assert_eq!(opener.len(), 1, "one opener grant: {opener:?}");
    let grant = opener[0].as_object().expect("a scoped grant, not a set");
    let mut keys: Vec<&str> = grant.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["allow", "identifier"]);
    assert_eq!(grant["identifier"], "opener:allow-open-url");
    let urls: Vec<&str> = grant["allow"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| {
            assert_eq!(a.as_object().unwrap().len(), 1, "{a}");
            a["url"].as_str().unwrap()
        })
        .collect();
    assert_eq!(
        urls,
        [
            "https://shakeshift.com/*",
            "https://github.com/DimazzzZ/*",
            "https://dexscreener.com/*",
            "https://app.rosen.tech/*",
            "https://newgtldprogram-aps.icann.org/*",
            "https://www.namebase.io/*",
            "https://metamask.io/*",
            "https://pancakeswap.finance/*",
        ]
    );
}
