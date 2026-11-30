//! The exchange's settings (`exchange_io/env.rs`): what the stored settings
//! read as, what a typed value must look like, and which clients they make.

use std::collections::HashMap;

use crate::exchange_io::env::{self, Config, Meeting};
use crate::noncustodial::network::Network;

fn settings(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (env::key(k, Network::Regtest), v.to_string()))
        .collect()
}

fn empty() -> Config {
    Config {
        relay_url: String::new(),
        watchtower_url: String::new(),
        btc_sources: Vec::new(),
        bitcoind_auth: None,
        nostr_relays: Vec::new(),
    }
}

// ---------------------------------------------------------------- reading

#[test]
fn stored_settings_are_trimmed_and_split_into_lists() {
    let cfg = env::config(
        &settings(&[
            (env::RELAY_KEY, "  http://127.0.0.1:8080  "),
            (env::WATCHTOWER_KEY, "https://tower.example"),
            (
                env::SOURCES_KEY,
                "http://127.0.0.1:3000,\n bitcoind+http://127.0.0.1:18443 ,,",
            ),
            (env::BITCOIND_AUTH_KEY, " user:pass "),
            (env::NOSTR_KEY, "ws://127.0.0.1:7000\nwss://relay.example, "),
        ]),
        Network::Regtest,
    );
    assert_eq!(cfg.relay_url, "http://127.0.0.1:8080");
    assert_eq!(cfg.watchtower_url, "https://tower.example");
    assert_eq!(
        cfg.btc_sources,
        vec!["http://127.0.0.1:3000", "bitcoind+http://127.0.0.1:18443"]
    );
    assert_eq!(cfg.bitcoind_auth.as_deref(), Some("user:pass"));
    assert_eq!(
        cfg.nostr_relays,
        vec!["ws://127.0.0.1:7000", "wss://relay.example"]
    );
}

/// A setting of another network is not this one's.
#[test]
fn nothing_stored_reads_as_the_networks_defaults() {
    let cfg = env::config(
        &settings(&[(env::RELAY_KEY, "http://127.0.0.1:1")]),
        Network::Main,
    );
    assert_eq!(cfg.relay_url, "");
    assert_eq!(cfg.watchtower_url, "");
    assert_eq!(
        cfg.btc_sources,
        crate::exchange_io::btc_source::default_sources(Network::Main)
    );
    assert_eq!(cfg.bitcoind_auth, None);
    assert!(cfg.nostr_relays.is_empty());
    assert_eq!(
        cfg.nostr(Network::Main),
        env::default_nostr_relays(Network::Main)
    );
    assert!(cfg.nostr(Network::Regtest).is_empty());
}

// ------------------------------------------------------------- validation

#[test]
fn a_typed_url_must_be_plain_ascii_without_a_login_and_https_or_local() {
    for (relay, watchtower, why) in [
        ("http://127.0.0.1:1/ä", "", "must be plain ASCII"),
        ("http://a b", "", "must be plain ASCII"),
        ("nonsense", "", "is not a URL"),
        (
            "https://u:p@relay.example",
            "",
            "must not carry a user name",
        ),
        ("", "https://u@tower.example", "must not carry a user name"),
        (
            "",
            "http://tower.example",
            "must be https, or http to this machine",
        ),
    ] {
        let e = env::validate(Network::Regtest, relay, watchtower, &[], None)
            .unwrap_err()
            .to_string();
        assert!(e.contains(why), "{relay} {watchtower}: {e}");
    }
    let e = env::validate(Network::Regtest, "", "ftp://x", &[], None)
        .unwrap_err()
        .to_string();
    assert!(e.contains("the watchtower URL"), "{e}");
}

#[test]
fn sources_are_trimmed_counted_and_checked_bitcoind_ones_without_their_prefix() {
    let cfg = env::validate(
        Network::Regtest,
        " https://relay.example ",
        "",
        &[
            " bitcoind+http://127.0.0.1:18443 ".into(),
            "".into(),
            "http://127.0.0.1:3000".into(),
        ],
        None,
    )
    .unwrap();
    assert_eq!(cfg.relay_url, "https://relay.example");
    assert_eq!(
        cfg.btc_sources,
        vec!["bitcoind+http://127.0.0.1:18443", "http://127.0.0.1:3000"]
    );

    let six: Vec<String> = (0..6).map(|i| format!("http://127.0.0.1:{i}")).collect();
    let e = env::validate(Network::Regtest, "", "", &six, None)
        .unwrap_err()
        .to_string();
    assert!(e.contains("at most 5 Bitcoin sources"), "{e}");

    let e = env::validate(
        Network::Regtest,
        "",
        "",
        &["bitcoind+http://u:p@127.0.0.1:1".into()],
        None,
    )
    .unwrap_err()
    .to_string();
    assert!(e.contains("the Bitcoin source must not carry"), "{e}");
}

#[test]
fn a_bitcoind_login_is_user_colon_password_or_empty_to_clear_it() {
    let v = |a: Option<&str>| env::validate(Network::Regtest, "", "", &[], a);
    assert_eq!(v(None).unwrap().bitcoind_auth, None);
    assert_eq!(v(Some("  ")).unwrap().bitcoind_auth.as_deref(), Some(""));
    assert_eq!(
        v(Some(" u:p@ss ")).unwrap().bitcoind_auth.as_deref(),
        Some("u:p@ss")
    );
    for bad in ["nocolon", "u:p ss", "ü:p"] {
        let e = v(Some(bad)).unwrap_err().to_string();
        assert!(e.contains("must be user:password"), "{bad}: {e}");
    }
}

#[test]
fn nostr_relays_are_wss_or_local_ws_at_most_ten_and_without_a_login() {
    let ok = env::with_nostr(
        empty(),
        &[
            " wss://relay.example ".into(),
            "".into(),
            "ws://127.0.0.1:7000".into(),
        ],
    )
    .unwrap();
    assert_eq!(
        ok.nostr_relays,
        vec!["wss://relay.example", "ws://127.0.0.1:7000"]
    );

    let eleven: Vec<String> = (0..11).map(|i| format!("wss://r{i}.example")).collect();
    let e = env::with_nostr(empty(), &eleven).unwrap_err().to_string();
    assert!(e.contains("at most 10 Nostr relays"), "{e}");

    for (url, why) in [
        ("wss://relay.example/ä", "must be plain ASCII"),
        ("relay.example", "is not a URL"),
        ("wss://u:p@relay.example", "must not carry a user name"),
        (
            "ws://relay.example",
            "must be wss://, or ws:// to this machine",
        ),
        (
            "https://relay.example",
            "must be wss://, or ws:// to this machine",
        ),
    ] {
        let e = env::with_nostr(empty(), &[url.into()])
            .unwrap_err()
            .to_string();
        assert!(e.contains(why), "{url}: {e}");
        assert!(e.contains(url), "{url}: {e}");
    }
}

// ----------------------------------------------------------------- clients

#[test]
fn the_bitcoind_login_goes_to_bitcoind_sources_only() {
    let mut cfg = empty();
    cfg.btc_sources = vec![
        "bitcoind+http://127.0.0.1:18443".into(),
        "http://127.0.0.1:3000".into(),
    ];
    cfg.bitcoind_auth = Some("user".into());
    let s = env::sources(&cfg).unwrap();
    assert_eq!(s[0].label(), "bitcoind@127.0.0.1");
    assert_eq!(s[1].label(), "127.0.0.1");

    // A URL that carries a login of its own is refused when one is set apart.
    cfg.btc_sources = vec!["bitcoind+http://a:b@127.0.0.1:18443".into()];
    assert!(env::sources(&cfg).is_err());
    cfg.bitcoind_auth = None;
    assert_eq!(env::sources(&cfg).unwrap().len(), 1);
}

#[test]
fn the_meeting_point_is_the_relay_then_nostr_then_none() {
    assert_eq!(Meeting::Relay.as_str(), "relay");
    assert_eq!(Meeting::Nostr.as_str(), "nostr");
    assert_eq!(Meeting::None.as_str(), "none");

    let mut cfg = empty();
    assert_eq!(env::meeting_point(&cfg, Network::Regtest), Meeting::None);
    assert_eq!(env::meeting_point_text(&cfg, Network::Regtest), "none");
    assert!(env::relay(&cfg, Network::Regtest).unwrap().is_none());

    // Main has default Nostr relays.
    assert_eq!(env::meeting_point(&cfg, Network::Main), Meeting::Nostr);
    cfg.nostr_relays = vec!["ws://127.0.0.1:7000".into(), "wss://r.example".into()];
    assert_eq!(
        env::meeting_point_text(&cfg, Network::Regtest),
        "Nostr relays ws://127.0.0.1:7000, wss://r.example"
    );
    assert!(env::relay(&cfg, Network::Regtest).unwrap().is_some());

    cfg.relay_url = "http://127.0.0.1:8080".into();
    assert_eq!(env::meeting_point(&cfg, Network::Regtest), Meeting::Relay);
    assert_eq!(
        env::meeting_point_text(&cfg, Network::Regtest),
        "http://127.0.0.1:8080"
    );
    assert!(env::relay(&cfg, Network::Regtest).unwrap().is_some());

    // A relay URL that is not one fails here, not later.
    cfg.relay_url = "http://relay.example".into();
    assert!(env::relay(&cfg, Network::Regtest).is_err());
}

#[test]
fn a_watchtower_is_built_only_when_set_and_valid() {
    let mut cfg = empty();
    assert!(env::watchtower(&cfg).unwrap().is_none());
    cfg.watchtower_url = "http://127.0.0.1:8080".into();
    assert!(env::watchtower(&cfg).unwrap().is_some());
    cfg.watchtower_url = "http://tower.example".into();
    assert!(env::watchtower(&cfg).is_err());
}

#[test]
fn only_the_bitcoind_login_keys_are_sensitive() {
    assert!(env::is_sensitive(env::BITCOIND_AUTH_KEY));
    assert!(env::is_sensitive(&env::key(
        env::BITCOIND_AUTH_KEY,
        Network::Main
    )));
    assert!(!env::is_sensitive("exchange_bitcoind_rpc_authx"));
    assert!(!env::is_sensitive(&env::key(env::RELAY_KEY, Network::Main)));
}
