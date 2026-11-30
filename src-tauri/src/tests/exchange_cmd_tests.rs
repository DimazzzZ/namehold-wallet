//! The exchange's gates (spec R17, review M3) and its settings rows.

use crate::commands::exchange::{
    refusal, settings_rows, NEEDS_LOCAL_NODE, NEEDS_NODE, NEEDS_RECOVERY_PHRASE, NEEDS_SENDING_NODE,
};
use crate::exchange_io::env;
use crate::noncustodial::network::Network;
use crate::noncustodial::rpc::ChainSource;

#[test]
fn every_refusal_has_its_own_sentence() {
    assert_eq!(
        refusal("ledger_hardware", ChainSource::LocalNode, true),
        Some(NEEDS_RECOVERY_PHRASE)
    );
    assert_eq!(
        refusal("watch_only", ChainSource::LocalNode, true),
        Some(NEEDS_RECOVERY_PHRASE)
    );
    assert_eq!(
        refusal("mnemonic_hot", ChainSource::Explorer, true),
        Some(NEEDS_NODE)
    );
    assert_eq!(
        refusal("mnemonic_hot", ChainSource::RemoteNode, true),
        Some(NEEDS_LOCAL_NODE)
    );
    assert_eq!(
        refusal("mnemonic_hot", ChainSource::LocalNode, false),
        Some(NEEDS_SENDING_NODE)
    );
    assert_eq!(refusal("mnemonic_hot", ChainSource::LocalNode, true), None);
}

/// A "local" source whose URL is another machine is a remote node to the
/// gates (`rpc::send_source`), and so to the exchange: `node_refusal` judges
/// the effective source, the commands and the sync step both ask it.
#[test]
fn a_local_source_on_another_machine_is_refused_as_remote() {
    use super::mock_node_rpc::MockNodeRpc;
    use crate::exchange_io::env::node_refusal;
    let settings = std::collections::HashMap::new();
    let mut far = MockNodeRpc::new().with_source(ChainSource::LocalNode);
    far.node_url = "http://10.0.0.5:14037".into();
    assert_eq!(
        node_refusal("mnemonic_hot", &far, &settings),
        Some(NEEDS_LOCAL_NODE)
    );
    let mut here = MockNodeRpc::new().with_source(ChainSource::LocalNode);
    here.node_url = "http://127.0.0.1:14037".into();
    assert_eq!(node_refusal("mnemonic_hot", &here, &settings), None);
    assert_eq!(
        node_refusal("watch_only", &here, &settings),
        Some(NEEDS_RECOVERY_PHRASE)
    );
}

#[test]
fn the_bitcoind_login_is_shown_only_as_set_changed_or_cleared() {
    let old = env::validate(Network::Regtest, "", "", &[], None).unwrap();
    let new = env::validate(
        Network::Regtest,
        "https://relay.example",
        "",
        &["bitcoind+http://127.0.0.1:18443".into()],
        Some("u:secretpass"),
    )
    .unwrap();
    let rows = serde_json::to_string(&settings_rows(&old, &new)).unwrap();
    assert!(rows.contains("set"));
    assert!(!rows.contains("secretpass"), "{rows}");
    let changed = env::validate(
        Network::Regtest,
        "https://relay.example",
        "",
        &["bitcoind+http://127.0.0.1:18443".into()],
        Some("u:other"),
    )
    .unwrap();
    let rows = serde_json::to_string(&settings_rows(&new, &changed)).unwrap();
    assert!(
        rows.contains("changed") && !rows.contains("other"),
        "{rows}"
    );
}

#[test]
fn settings_refuse_cleartext_to_another_host_and_logins_in_urls() {
    assert!(env::validate(Network::Regtest, "http://relay.example", "", &[], None).is_err());
    assert!(env::validate(
        Network::Regtest,
        "",
        "",
        &["http://mempool.example/api".into()],
        None
    )
    .is_err());
    assert!(env::validate(
        Network::Regtest,
        "",
        "",
        &["bitcoind+http://u:p@127.0.0.1:18443".into()],
        None
    )
    .is_err());
    assert!(env::validate(
        Network::Regtest,
        "http://127.0.0.1:8787",
        "",
        &["bitcoind+http://127.0.0.1:18443".into()],
        None
    )
    .is_ok());
    assert!(env::validate(
        Network::Regtest,
        "",
        "",
        &vec!["https://a.example".to_string(); 6],
        None
    )
    .is_err());
}

#[test]
fn a_mainnet_lock_needs_two_sources_and_the_settings_say_so() {
    use crate::exchange_io::btc_observe::enough_sources;
    assert!(enough_sources(Network::Main, 1).is_err());
    assert!(enough_sources(Network::Testnet, 1).is_err());
    assert!(enough_sources(Network::Main, 2).is_ok());
    assert!(enough_sources(Network::Regtest, 1).is_ok());
    let one = vec!["https://a.example/api".to_string()];
    let e = env::validate(Network::Main, "", "", &one, None)
        .unwrap_err()
        .to_string();
    assert!(e.contains("at least 2"), "{e}");
    assert!(env::validate(Network::Regtest, "", "", &one, None).is_ok());
    let two = vec![
        "https://a.example/api".into(),
        "https://b.example/api".into(),
    ];
    assert!(env::validate(Network::Main, "", "", &two, None).is_ok());
    // An empty list is the defaults, which hold two.
    assert!(env::validate(Network::Main, "", "", &[], None).is_ok());
    assert_eq!(
        crate::exchange_io::btc_source::default_sources(Network::Main).len(),
        2
    );
}

#[test]
fn the_bitcoind_login_is_a_sensitive_setting_on_every_network() {
    for n in crate::noncustodial::network::Network::ALL {
        assert!(crate::security::is_sensitive_key(&env::key(
            env::BITCOIND_AUTH_KEY,
            n
        )));
    }
    assert!(!crate::security::is_sensitive_key(&env::key(
        env::RELAY_KEY,
        crate::noncustodial::network::Network::Main
    )));
}

#[test]
fn hns_amounts_cross_the_bridge_as_plain_decimals() {
    // QA finding: "1.000000 HNS" with its unit made every offer untakeable
    // in the UI, which parses digits only (src/lib/hnsAmount.ts).
    use crate::commands::exchange::hns_text;
    assert_eq!(hns_text(1_000_000), "1.000000");
    assert_eq!(hns_text(7_777_777), "7.777777");
    assert_eq!(hns_text(0), "0.000000");
    assert_eq!(hns_text(u64::MAX), "18446744073709.551615");
}

#[test]
fn get_settings_redacts_the_exchange_bitcoind_login() {
    // QA finding: the redaction listed sensitive keys by name and missed the
    // exchange's per-network login.
    let mut m = std::collections::HashMap::new();
    let k = env::key(
        env::BITCOIND_AUTH_KEY,
        crate::noncustodial::network::Network::Regtest,
    );
    m.insert(k.clone(), "u:secretpass".to_string());
    m.insert("node_rpc_api_key".to_string(), "abc".to_string());
    m.insert("close_to_tray".to_string(), "true".to_string());
    crate::commands::settings::redact(&mut m);
    assert!(!m.contains_key(&k));
    assert_eq!(
        m.get(&format!("__has_{k}")).map(String::as_str),
        Some("true")
    );
    assert!(!m.contains_key("node_rpc_api_key"));
    assert_eq!(m.get("close_to_tray").map(String::as_str), Some("true"));
    assert!(!serde_json::to_string(&m).unwrap().contains("secretpass"));
}

#[test]
fn every_event_has_a_notification_sentence() {
    use crate::exchange_io::job::{event_text, Event};
    for e in [
        Event::NeedsCommit {
            trade_id: "t".into(),
            deadline: 1_800_000_000,
        },
        Event::Revealed {
            trade_id: "t".into(),
            claim_by: 1_800_000_000,
        },
        Event::Completed {
            trade_id: "t".into(),
        },
        Event::Refunded {
            trade_id: "t".into(),
        },
        Event::NeedsAttention {
            trade_id: "t".into(),
        },
    ] {
        let (s, b) = event_text(&e);
        assert!(s.starts_with("Exchange: ") && !b.is_empty());
    }
    let (_, b) = event_text(&Event::Revealed {
        trade_id: "t".into(),
        claim_by: 1_800_000_000,
    });
    assert!(b.contains("2027-01-15"), "{b}");
}

#[test]
fn the_commit_windows_show_what_the_signed_transactions_do() {
    // Spec R16: amounts and destinations read from the transactions.
    use super::exchange_fixture as fx;
    use crate::noncustodial::exchange::{btc_htlc, hns_htlc, review};
    let t = fx::trade();
    let lock = btc_htlc::lock_address(fx::NET, &t.terms.btc_params().unwrap()).to_string();
    let b = review::buyer_rows(&t.buyer, &t.terms, &lock)
        .unwrap()
        .to_string();
    assert!(b.contains(&review::sats_text(t.buyer.funding.output[0].value.to_sat())));
    assert!(b.contains(&t.buyer.hns_claim.to_address));
    assert!(b.contains(&lock));
    assert!(b.contains("1 confirmation,"), "{b}");
    assert!(!b.contains("HNS HNS"), "{b}");
    let hlock = hns_htlc::lock_address(fx::NET, &t.terms.hns_params().unwrap()).unwrap();
    let s = review::seller_rows(&t.seller, &t.terms, 1234, &hlock)
        .unwrap()
        .to_string();
    assert!(s.contains("5000.000000 HNS"), "{s}");
    // R16: the deadline on the Seller's side too, not only the refund times.
    assert!(
        s.contains(&review::time_text(t.terms.reveal_deadline)),
        "{s}"
    );
    assert!(s.contains("0.001234 HNS"), "{s}");
    assert!(s.contains(&fx::btc_address(&fx::seller_master(), 0, 0).to_string()));
    assert!(!s.contains("HNS HNS"), "{s}");
    assert_eq!(review::confirmations_text(6), "6 confirmations");
}

/// What the window shows is what the user trusts: a Commit whose signed
/// transactions cannot be read is refused, never shown with a 0 or a blank
/// (CODING_STANDARDS "Fail closed on what the user is asked to trust").
#[test]
fn a_commit_whose_transactions_cannot_be_read_is_refused_not_shown() {
    use super::exchange_fixture as fx;
    use crate::noncustodial::exchange::{btc_htlc, hns_htlc, review};
    let refused = |e: crate::error::AppError| {
        let m = e.to_string();
        assert!(m.contains("nothing is signed"), "{m}");
        assert!(
            !m.contains('0'),
            "no number stands in for the missing one: {m}"
        );
    };
    let lock =
        |t: &fx::Trade| btc_htlc::lock_address(fx::NET, &t.terms.btc_params().unwrap()).to_string();
    let hlock =
        |t: &fx::Trade| hns_htlc::lock_address(fx::NET, &t.terms.hns_params().unwrap()).unwrap();

    let mut t = fx::trade();
    t.buyer.funding.output.clear();
    refused(review::buyer_rows(&t.buyer, &t.terms, &lock(&t)).unwrap_err());

    let mut t = fx::trade();
    t.buyer.btc_refunds.clear();
    refused(review::buyer_rows(&t.buyer, &t.terms, &lock(&t)).unwrap_err());

    let mut t = fx::trade();
    t.buyer.hns_claim.to_value = t.buyer.hns_claim.lock_value + 1;
    refused(review::buyer_rows(&t.buyer, &t.terms, &lock(&t)).unwrap_err());

    let mut t = fx::trade();
    t.seller.btc_claims.clear();
    refused(review::seller_rows(&t.seller, &t.terms, 1, &hlock(&t)).unwrap_err());

    let mut t = fx::trade();
    t.seller.hns_refund.outputs.clear();
    refused(review::seller_rows(&t.seller, &t.terms, 1, &hlock(&t)).unwrap_err());

    let mut t = fx::trade();
    t.seller.btc_claims[0].tx_hex = "zz".into();
    refused(review::seller_rows(&t.seller, &t.terms, 1, &hlock(&t)).unwrap_err());
}

/// R17 on the page (QA 2026-11-11, Q9): a watch-only profile gets the
/// overview with its refusal, never the generic "active profile is
/// watch-only" error of the signing context, so the page can show the amber
/// banner and still read the order book.
#[test]
fn a_watch_only_profile_gets_an_overview_that_says_why_it_cannot_trade() {
    use crate::commands::exchange::{overview_of, View};
    use crate::db::queries::{insert_wallet_profile, set_active_profile};
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    crate::db::migrations::run(&conn).unwrap();
    insert_wallet_profile(
        &conn,
        "watch",
        "Watch",
        "watch_only_xpub",
        "regtest",
        "xpubFAKE",
        0,
        true,
    )
    .unwrap();
    set_active_profile(&conn, "watch").unwrap();
    let view = View::load(&conn).expect("a watch-only profile has a view");
    assert_eq!(view.profile_kind, "watch_only_xpub");
    assert_eq!(view.network, Network::Regtest);
    let o = overview_of(&conn, &view).unwrap();
    assert!(!o.available);
    assert!(!o.enabled);
    assert_eq!(o.refusal.as_deref(), Some(NEEDS_RECOVERY_PHRASE));
    assert_eq!(o.network, "regtest");
}

/// Spec R27 (QA Q3): an estimate wins; with none, the rate is the highest
/// relay floor times the factor and is marked a fallback; with neither,
/// nothing is signed.
#[test]
fn the_bitcoin_fee_rate_falls_back_to_the_relay_floor_and_says_so() {
    use crate::commands::exchange::{btc_rate_note, pick_btc_rate, BtcRate, FLOOR_RATE_FACTOR};
    // The median of the estimates, capped; the floors are not consulted.
    assert_eq!(
        pick_btc_rate(&[3, 9, 5], &[1], &[]).unwrap(),
        BtcRate {
            sat_per_vb: 5,
            fallback: false
        }
    );
    assert_eq!(pick_btc_rate(&[9000], &[], &[]).unwrap().sat_per_vb, 500);
    // No estimate: the highest floor, times the factor, marked.
    let r = pick_btc_rate(&[], &[1, 4], &["a".into()]).unwrap();
    assert_eq!(
        r,
        BtcRate {
            sat_per_vb: 4 * FLOOR_RATE_FACTOR,
            fallback: true
        }
    );
    let note = btc_rate_note(r);
    assert!(note.starts_with("8 sat/vB"), "{note}");
    assert!(note.contains("no fee estimate"), "{note}");
    // Neither: refused, with every source's reason.
    let e = pick_btc_rate(&[], &[], &["s1: down".into(), "s2: no rate".into()])
        .unwrap_err()
        .to_string();
    assert!(e.contains("nothing was signed"), "{e}");
    assert!(e.contains("s1: down; s2: no rate"), "{e}");
}

// ------------------------------------------- Nostr relays (spec 2026-11-12)

mod nostr_settings {
    use crate::commands::exchange::settings_rows;
    use crate::exchange_io::env::{self, Meeting};
    use crate::noncustodial::network::Network;
    use std::collections::HashMap;

    fn base() -> env::Config {
        env::validate(Network::Main, "", "", &[], None).unwrap()
    }

    #[test]
    fn settings_take_nostr_relays_only_as_wss_without_logins() {
        let ok = |l: &[&str]| {
            env::with_nostr(base(), &l.iter().map(|s| s.to_string()).collect::<Vec<_>>())
        };
        assert_eq!(
            ok(&[" wss://relay.example ", "", "ws://127.0.0.1:7777"])
                .unwrap()
                .nostr_relays,
            vec!["wss://relay.example", "ws://127.0.0.1:7777"]
        );
        for bad in [
            "https://relay.example",
            "ws://relay.example",
            "wss://user:pass@relay.example",
            "wss://re lay.example",
            "wss://réla.example",
            "relay.example",
        ] {
            assert!(ok(&[bad]).is_err(), "took {bad}");
        }
        let eleven: Vec<String> = (0..11).map(|i| format!("wss://r{i}.example")).collect();
        assert!(env::with_nostr(base(), &eleven).is_err());
    }

    #[test]
    fn the_defaults_are_the_six_checked_relays_on_main_and_testnet_and_none_on_regtest() {
        let six: Vec<String> = env::DEFAULT_NOSTR_RELAYS
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(six.len(), 6);
        assert!(six.iter().all(|r| r.starts_with("wss://")));
        let cfg = env::config(&HashMap::new(), Network::Main);
        assert!(cfg.nostr_relays.is_empty(), "nothing stored");
        assert_eq!(cfg.nostr(Network::Main), six);
        assert_eq!(cfg.nostr(Network::Testnet), six);
        assert!(cfg.nostr(Network::Regtest).is_empty());
        assert!(cfg.nostr(Network::Simnet).is_empty());
        // A stored list replaces the defaults.
        let mut s = HashMap::new();
        s.insert(
            env::key(env::NOSTR_KEY, Network::Main),
            "wss://a.example\nwss://b.example".to_owned(),
        );
        assert_eq!(
            env::config(&s, Network::Main).nostr(Network::Main),
            vec!["wss://a.example", "wss://b.example"]
        );
    }

    #[test]
    fn meeting_point_is_the_custom_relay_then_nostr_then_none() {
        let main = env::config(&HashMap::new(), Network::Main);
        assert_eq!(env::meeting_point(&main, Network::Main), Meeting::Nostr);
        let regtest = env::config(&HashMap::new(), Network::Regtest);
        assert_eq!(
            env::meeting_point(&regtest, Network::Regtest),
            Meeting::None
        );
        assert!(env::relay(&regtest, Network::Regtest).unwrap().is_none());
        let mut custom = main.clone();
        custom.relay_url = "https://relay.example".into();
        assert_eq!(env::meeting_point(&custom, Network::Main), Meeting::Relay);
        assert!(env::relay(&custom, Network::Main).unwrap().is_some());
        let nostr_regtest = env::with_nostr(regtest, &["ws://127.0.0.1:7777".to_owned()]).unwrap();
        assert_eq!(
            env::meeting_point(&nostr_regtest, Network::Regtest),
            Meeting::Nostr
        );
    }

    /// The publication window names where the offer goes; over Nostr the
    /// custom relay is empty and must not be what it shows.
    #[test]
    fn the_meeting_point_is_named_for_the_secure_window() {
        let regtest = env::config(&HashMap::new(), Network::Regtest);
        assert_eq!(env::meeting_point_text(&regtest, Network::Regtest), "none");
        let nostr = env::with_nostr(
            regtest.clone(),
            &[
                "ws://127.0.0.1:7777".to_owned(),
                "ws://127.0.0.1:7778".to_owned(),
            ],
        )
        .unwrap();
        assert_eq!(
            env::meeting_point_text(&nostr, Network::Regtest),
            "Nostr relays ws://127.0.0.1:7777, ws://127.0.0.1:7778"
        );
        let mut custom = nostr;
        custom.relay_url = "http://127.0.0.1:8787".into();
        assert_eq!(
            env::meeting_point_text(&custom, Network::Regtest),
            "http://127.0.0.1:8787"
        );
        let main = env::config(&HashMap::new(), Network::Main);
        assert!(env::meeting_point_text(&main, Network::Main).starts_with("Nostr relays wss://"));
    }

    #[test]
    fn a_nostr_change_is_a_row_of_the_secure_window() {
        let old = base();
        let new = env::with_nostr(base(), &["wss://a.example".to_owned()]).unwrap();
        let rows = serde_json::to_string(&settings_rows(&old, &new)).unwrap();
        assert!(rows.contains("Nostr relays"), "{rows}");
        assert!(rows.contains("the defaults → wss://a.example"), "{rows}");
        assert!(settings_rows(&new, &new).is_empty());
    }
}

/// The page reads the network's trade limits from the overview, so the form
/// can say what fits before anything is sent (one copy of the numbers).
#[test]
fn the_overview_carries_the_trade_limits() {
    use crate::commands::exchange::{overview_of, View};
    use crate::db::queries::{insert_wallet_profile, set_active_profile};
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    crate::db::migrations::run(&conn).unwrap();
    insert_wallet_profile(
        &conn,
        "w",
        "W",
        "watch_only_xpub",
        "mainnet",
        "xpubFAKE",
        0,
        true,
    )
    .unwrap();
    set_active_profile(&conn, "w").unwrap();
    let o = overview_of(&conn, &View::load(&conn).unwrap()).unwrap();
    assert_eq!((o.trade_min_sats, o.trade_max_sats), (50_000, 10_000_000));
    let json = serde_json::to_value(&o).unwrap();
    assert_eq!(json["tradeMinSats"], 50_000);
    assert_eq!(json["tradeMaxSats"], 10_000_000);
}

/// The backend's own refusal (the form refuses first) says what the trade is
/// worth and what the limits are, in sats and BTC.
#[test]
fn a_trade_outside_the_limits_is_refused_with_its_worth() {
    use crate::commands::exchange::check_trade_worth;
    let p = crate::exchange_io::env::policy(Network::Main);
    let e = check_trade_worth(4_000, 4_000, &p).unwrap_err().to_string();
    assert_eq!(
        e,
        "Invalid input: this trade is worth 4,000 sats; each trade must be worth 50,000 to 10,000,000 sats (0.0005 to 0.1 BTC)"
    );
    let e = check_trade_worth(60_000, 12_000_000, &p)
        .unwrap_err()
        .to_string();
    assert!(e.contains("worth 12,000,000 sats;"), "{e}");
    assert!(check_trade_worth(50_000, 10_000_000, &p).is_ok());
}

/// An offer's total (kept on this device only) may be any amount from one
/// smallest trade up: above the largest trade is the point of it, and it is
/// not held to the per-trade BTC limits.
#[test]
fn an_offers_total_below_its_smallest_trade_is_refused() {
    use crate::commands::exchange::check_offer_total;
    let hns = 1_000_000u64;
    let e = check_offer_total(1_000 * hns, Some(999 * hns))
        .unwrap_err()
        .to_string();
    assert_eq!(
        e,
        "Invalid input: the total is below the smallest trade (1000.000000 HNS)"
    );
    assert!(check_offer_total(1_000 * hns, Some(1_000 * hns)).is_ok());
    assert!(check_offer_total(1_000 * hns, Some(416_000 * hns)).is_ok());
    assert!(check_offer_total(1_000 * hns, None).is_ok());
}

/// My offers carries the total and what is left of it; an offer without a
/// total carries neither.
#[test]
fn my_offers_row_says_how_much_is_left() {
    use crate::commands::exchange::own_offer_row;
    use crate::exchange_io::store::OwnOffer;
    use crate::noncustodial::exchange::relay_msg::{self, Offer, Side};
    let key = relay_msg::new_relay_key();
    let signed = Offer {
        version: relay_msg::MSG_VERSION,
        network: "regtest".into(),
        side: Side::Sell,
        price_msat_per_hns: 20_000,
        min_hns: 1_000_000_000,
        max_hns: 10_000_000_000,
        maker_relay_pubkey: relay_msg::relay_pubkey_hex(&key),
        created_at: 1,
        expires_at: 2,
        nonce: relay_msg::random_hex16(),
    }
    .sign(&key)
    .unwrap();
    let mut o = OwnOffer {
        id: signed.offer.id(),
        network: "regtest".into(),
        side: Side::Sell,
        signed,
        relay_key: key,
        live: true,
        last_published_at: None,
        last_error: None,
        total_hns: None,
    };
    let row = serde_json::to_value(own_offer_row(&o, &[], true)).unwrap();
    assert!(
        row["totalHns"].is_null() && row["leftHns"].is_null(),
        "{row}"
    );
    o.total_hns = Some(416_000_000_000);
    let row = serde_json::to_value(own_offer_row(&o, &[], true)).unwrap();
    assert_eq!(row["totalHns"], "416000.000000");
    assert_eq!(row["leftHns"], "416000.000000");
}
