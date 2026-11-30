//! The relay server's edges that `relay_server_tests` does not reach: a
//! watchtower round over jobs it cannot run (a corrupted row, a network it
//! does not know or does not watch, no node), the node check, the config
//! file's refusals, and the store's answer to rows it cannot read.

use std::collections::HashMap;

use crate::exchange_io::btc_source::BtcSource;
use crate::noncustodial::exchange::engine::{Chain, SentLog, Status};
use crate::noncustodial::exchange::watch::WatchJob;
use crate::noncustodial::network::Network;
use crate::noncustodial::node_rpc::NodeRpc;
use crate::noncustodial::rpc::BlockchainInfo;
use crate::relay_server::config::Config;
use crate::relay_server::store::{self, JobRow, Store};
use crate::relay_server::watchtower::{self, NetworkIo};
use crate::tests::exchange_fixture as fx;
use crate::tests::mock_node_rpc::{MockNodeRpc, RpcCall};

const NOW: u64 = 1_800_000_000;

fn job_row(id: &str, network: &str, json: &str, sent_json: &str) -> JobRow {
    JobRow {
        id: id.into(),
        network: network.into(),
        json: json.into(),
        status_json: serde_json::to_string(&Status::CannotCheck { chain: Chain::Hns }).unwrap(),
        sent_json: sent_json.into(),
        created_at: NOW,
        updated_at: NOW,
        finished_at: None,
        last_error: None,
    }
}

fn seller_job_json() -> String {
    serde_json::to_string(&WatchJob::from_holdings(&fx::trade().seller())).unwrap()
}

fn empty_sent() -> String {
    serde_json::to_string(&SentLog::default()).unwrap()
}

fn store_with(rows: &[JobRow]) -> Store {
    let s = Store::open_in_memory().unwrap();
    for r in rows {
        store::insert_job(&s.lock().unwrap(), r).unwrap();
    }
    s
}

fn node_on(chain: Option<&str>) -> MockNodeRpc {
    MockNodeRpc::new().with_blockchain_info(BlockchainInfo {
        blocks: 100,
        chain: chain.map(str::to_owned),
        mediantime: Some(NOW),
        ..Default::default()
    })
}

// -------------------------------------------------------------- watchtower

#[tokio::test]
async fn a_node_that_cannot_be_read_or_names_no_network_is_not_used() {
    let unread = MockNodeRpc::new().with_blockchain_info_err("connection refused");
    let e = watchtower::node_on_network(&unread, Network::Regtest)
        .await
        .unwrap_err();
    assert!(e.starts_with("HNS: the node could not be read"), "{e}");
    assert!(e.contains("connection refused"), "{e}");

    let silent = node_on(None);
    assert_eq!(
        watchtower::node_on_network(&silent, Network::Regtest).await,
        Err("HNS: the node did not report its network".to_owned())
    );
    assert_eq!(
        watchtower::node_on_network(&node_on(Some("regtest")), Network::Regtest).await,
        Ok(())
    );
}

#[tokio::test]
async fn a_job_whose_stored_rows_do_not_parse_is_reported_and_left_as_it_was() {
    let rows = [
        job_row("a-bad-job", "regtest", "{not json", &empty_sent()),
        job_row("b-bad-sent", "regtest", &seller_job_json(), "[1,2"),
    ];
    let s = store_with(&rows);
    let io = HashMap::new();
    let out = watchtower::tick(&s, &io, NOW + 60).await.unwrap();
    assert_eq!(out.len(), 2);
    assert_eq!(out[0].id, "a-bad-job");
    assert_eq!(out[0].status, None);
    assert!(out[0].sent.is_empty());
    assert_eq!(out[0].errors.len(), 1);
    assert!(
        out[0].errors[0].starts_with("the stored job is corrupted"),
        "{:?}",
        out[0].errors
    );
    assert!(
        out[1].errors[0].starts_with("the stored sent log is corrupted"),
        "{:?}",
        out[1].errors
    );
    // Nothing was decided, so nothing was written.
    for r in &rows {
        assert_eq!(
            store::get_job(&s.lock().unwrap(), &r.id).unwrap().as_ref(),
            Some(r)
        );
    }
}

#[tokio::test]
async fn a_job_of_a_network_the_server_does_not_know_or_watch_is_reported() {
    let job = seller_job_json();
    let rows = [
        job_row("a-unknown", "bogusnet", &job, &empty_sent()),
        job_row("b-unwatched", "testnet", &job, &empty_sent()),
    ];
    let s = store_with(&rows);
    let sources: Vec<Box<dyn BtcSource>> = Vec::new();
    let node = node_on(Some("regtest"));
    let mut io = HashMap::new();
    io.insert(
        Network::Regtest,
        NetworkIo {
            node: Some(&node as &dyn NodeRpc),
            sources: &sources,
        },
    );
    let out = watchtower::tick(&s, &io, NOW + 60).await.unwrap();
    assert_eq!(out[0].errors, vec!["unknown network 'bogusnet'".to_owned()]);
    assert_eq!(
        out[1].errors,
        vec!["this server runs no watchtower for 'testnet'".to_owned()]
    );
    assert!(out.iter().all(|o| o.status.is_none()));
    assert!(
        node.calls().is_empty(),
        "no job of the node's network ran, so the node was not asked"
    );
    for r in &rows {
        assert_eq!(
            store::get_job(&s.lock().unwrap(), &r.id).unwrap().as_ref(),
            Some(r)
        );
    }
}

#[tokio::test]
async fn the_node_is_checked_once_per_round_for_all_jobs_of_its_network() {
    let t = fx::trade();
    let seller = serde_json::to_string(&WatchJob::from_holdings(&t.seller())).unwrap();
    let buyer = serde_json::to_string(&WatchJob::from_holdings(&t.buyer())).unwrap();
    let s = store_with(&[
        job_row("a-seller", "regtest", &seller, &empty_sent()),
        job_row("b-buyer", "regtest", &buyer, &empty_sent()),
    ]);
    // A node on another chain: checked once, refused for both jobs, and
    // then not read again (the step runs without it).
    let node = node_on(Some("main"));
    let sources: Vec<Box<dyn BtcSource>> = Vec::new();
    let mut io = HashMap::new();
    io.insert(
        Network::Regtest,
        NetworkIo {
            node: Some(&node as &dyn NodeRpc),
            sources: &sources,
        },
    );
    let out = watchtower::tick(&s, &io, NOW + 60).await.unwrap();
    assert_eq!(out.len(), 2);
    for o in &out {
        assert!(
            o.errors
                .iter()
                .any(|e| e == "HNS: the node is on 'main', not 'regtest'"),
            "{:?}",
            o.errors
        );
        assert_eq!(o.status, Some(Status::CannotCheck { chain: Chain::Hns }));
    }
    assert_eq!(node.calls(), vec![RpcCall::BlockchainInfo]);
}

#[tokio::test]
async fn a_network_without_a_node_steps_with_nothing_read_on_the_hns_chain() {
    let s = store_with(&[job_row(
        "a-seller",
        "regtest",
        &seller_job_json(),
        &empty_sent(),
    )]);
    let sources: Vec<Box<dyn BtcSource>> = Vec::new();
    let mut io = HashMap::new();
    io.insert(
        Network::Regtest,
        NetworkIo {
            node: None,
            sources: &sources,
        },
    );
    let now = NOW + 60;
    let out = watchtower::tick(&s, &io, now).await.unwrap();
    assert_eq!(
        out[0].status,
        Some(Status::CannotCheck { chain: Chain::Hns })
    );
    assert!(out[0].sent.is_empty());
    // No node error: only the Bitcoin side, which has no source here.
    assert!(
        out[0].errors.iter().all(|e| !e.starts_with("HNS:")),
        "{:?}",
        out[0].errors
    );
    assert!(out[0].errors.iter().any(|e| e.starts_with("Bitcoin:")));
    let row = store::get_job(&s.lock().unwrap(), "a-seller")
        .unwrap()
        .unwrap();
    assert_eq!(row.updated_at, now);
    assert_eq!(row.finished_at, None);
    assert_eq!(
        row.last_error.as_deref(),
        Some(out[0].errors.join("; ").as_str())
    );
}

// ------------------------------------------------------------------ config

fn config_with(listen: &str, db_path: &str, networks: &str) -> String {
    format!(r#"{{"listen": "{listen}", "dbPath": "{db_path}", "networks": {networks}}}"#)
}

fn refusal(json: &str) -> String {
    Config::parse(json).unwrap_err().to_string()
}

#[test]
fn config_refuses_a_node_url_that_is_not_a_url() {
    let e = refusal(&config_with(
        "127.0.0.1:0",
        "relay.db",
        r#"{"regtest": {"node": {"url": "not a url"}, "btcSources": []}}"#,
    ));
    assert!(e.contains("regtest: the node URL is not a URL"), "{e}");
}

#[test]
fn config_refuses_an_empty_database_path_and_no_network() {
    for db in ["", "   "] {
        let e = refusal(&config_with("127.0.0.1:0", db, r#"{"testnet": {}}"#));
        assert!(e.contains("dbPath is empty"), "{db:?}: {e}");
    }
    let e = refusal(&config_with("127.0.0.1:0", "relay.db", "{}"));
    assert!(e.contains("no network is served"), "{e}");
}

#[test]
fn config_refuses_a_listen_address_that_is_not_one() {
    let e = refusal(&config_with("localhost", "relay.db", r#"{"testnet": {}}"#));
    assert!(e.contains("listen 'localhost'"), "{e}");
}

#[test]
fn config_lists_served_networks_sorted_and_watches_only_those_with_a_node() {
    let c = Config::parse(&config_with(
        "127.0.0.1:0",
        "relay.db",
        r#"{
            "testnet": {},
            "regtest": {"node": {"url": "https://node.example"}, "btcSources": ["bitcoind+http://u:p@127.0.0.1:18443"]}
        }"#,
    ))
    .unwrap();
    assert_eq!(c.network_names(), vec!["regtest", "testnet"]);
    assert!(c.watches(Network::Regtest));
    assert!(!c.watches(Network::Testnet));
    assert!(!c.watches(Network::Main));
    assert_eq!(c.serves("regtest"), Some(Network::Regtest));
    assert_eq!(c.serves("main"), None, "not served");
    assert_eq!(c.serves("Regtest"), None, "not the canonical spelling");
}

#[test]
fn config_refuses_a_file_that_is_not_its_json_or_a_bitcoin_source_it_cannot_use() {
    let e =
        refusal(r#"{"listen": "127.0.0.1:0", "dbPath": "relay.db", "networks": {}, "extra": 1}"#);
    assert!(e.contains("relay config:"), "{e}");
    assert!(e.contains("unknown field"), "{e}");
    // A Bitcoin source over plain http to another machine.
    let e = refusal(&config_with(
        "127.0.0.1:0",
        "relay.db",
        r#"{"testnet": {"btcSources": ["http://btc.example/api"]}}"#,
    ));
    assert!(e.contains("relay config: testnet: "), "{e}");
}

// ------------------------------------------------------------------- store

/// A row whose integer column holds a negative number (never written by the
/// server, which stores Unix seconds) is an error, not a wrapped `u64`.
#[test]
fn the_store_refuses_a_negative_time_rather_than_wrap_it() {
    let s = Store::open_in_memory().unwrap();
    let c = s.lock().unwrap();
    c.execute_batch(
        "INSERT INTO offers (id, network, maker_key, json, created_at, last_seen, expires_at, withdrawn_at)
         VALUES ('o1', 'regtest', 'k', '{}', -1, 0, 9000000000, NULL);
         INSERT INTO offers (id, network, maker_key, json, created_at, last_seen, expires_at, withdrawn_at)
         VALUES ('o2', 'regtest', 'k', '{}', 1, 1, 9000000000, -5);
         INSERT INTO watch_jobs (id, network, json, status_json, sent_json, created_at, updated_at, finished_at, last_error)
         VALUES ('j1', 'regtest', '{}', '{}', '{}', -1, 1, NULL, NULL);
         INSERT INTO watch_jobs (id, network, json, status_json, sent_json, created_at, updated_at, finished_at, last_error)
         VALUES ('j2', 'regtest', '{}', '{}', '{}', 1, 1, -7, NULL);",
    )
    .unwrap();
    assert!(store::get_offer(&c, "o1").is_err());
    assert!(store::get_offer(&c, "o2").is_err());
    assert!(store::live_offers(&c, "regtest", 1, 1_000_000_000, 10).is_err());
    assert!(store::get_job(&c, "j1").is_err());
    assert!(store::get_job(&c, "j2").is_err());
    assert!(store::jobs_to_run(&c, 0).is_err());
}

/// Every store function reports a database it cannot use (here one without
/// the relay's tables) as an error instead of panicking.
#[test]
fn every_store_function_reports_a_database_without_its_tables() {
    let c = rusqlite::Connection::open_in_memory().unwrap();
    let offer = store::OfferRow {
        id: "o".into(),
        network: "regtest".into(),
        maker_key: "k".into(),
        json: "{}".into(),
        created_at: NOW,
        last_seen: NOW,
        expires_at: NOW + 1,
        withdrawn_at: None,
    };
    assert!(store::get_offer(&c, "o").is_err());
    assert!(store::insert_offer(&c, &offer).is_err());
    assert!(store::touch_offer(&c, "o", NOW).is_err());
    assert!(store::withdraw_offer(&c, "o", NOW).is_err());
    assert!(store::count_live_by_maker(&c, "k", NOW, 180).is_err());
    assert!(store::offer_is_live(&c, "o", NOW, 180).is_err());
    assert!(store::live_offers(&c, "regtest", NOW, 180, 10).is_err());
    assert!(store::message_exists(&c, "m").is_err());
    assert!(store::insert_message(&c, "m", "to", "from", "{}", NOW).is_err());
    assert!(store::count_from_since(&c, "from", 0).is_err());
    assert!(store::messages_after(&c, "to", 0, 0, 10).is_err());
    assert!(store::get_job(&c, "j").is_err());
    assert!(store::insert_job(&c, &job_row("j", "regtest", "{}", "{}")).is_err());
    assert!(store::jobs_to_run(&c, 0).is_err());
    let u = store::JobUpdate {
        status_json: None,
        sent_json: "{}",
        finished: false,
        last_error: None,
    };
    assert!(store::save_job_step(&c, "j", &u, NOW).is_err());
    assert!(store::purge(&c, NOW, 0, 0, 0).is_err());
    // With only the offers table, the purge fails on the messages; with
    // offers and messages, on the jobs.
    c.execute_batch(
        "CREATE TABLE offers (id TEXT, network TEXT, maker_key TEXT, json TEXT, created_at INTEGER,
            last_seen INTEGER, expires_at INTEGER, withdrawn_at INTEGER);",
    )
    .unwrap();
    assert!(store::purge(&c, NOW, 0, 0, 0).is_err());
    c.execute_batch(
        "CREATE TABLE messages (seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT, to_key TEXT,
            from_key TEXT, json TEXT, received_at INTEGER);",
    )
    .unwrap();
    assert!(store::purge(&c, NOW, 0, 0, 0).is_err());
}

/// A watch tick on a store whose tables are gone reports the error.
#[tokio::test]
async fn a_watch_tick_on_a_store_it_cannot_read_is_an_error() {
    let s = Store::open_in_memory().unwrap();
    s.lock()
        .unwrap()
        .execute_batch("DROP TABLE watch_jobs;")
        .unwrap();
    let io = HashMap::new();
    assert!(watchtower::tick(&s, &io, NOW).await.is_err());
}

/// A request that panicked while it held the database leaves the lock
/// poisoned: every later use is refused as a lock error, and the watchtower
/// round stops there.
#[tokio::test]
async fn a_poisoned_store_lock_is_an_error_not_a_panic() {
    let s = Store::open_in_memory().unwrap();
    std::thread::scope(|scope| {
        let held = scope.spawn(|| {
            let _c = s.lock().unwrap();
            panic!("a request failed while it held the database");
        });
        assert!(held.join().is_err());
    });
    let e = s.lock().err().expect("the lock is poisoned");
    assert!(matches!(e, crate::error::AppError::Lock(_)), "{e:?}");
    assert!(e
        .to_string()
        .contains("the relay database lock is poisoned"));
    let io = HashMap::new();
    let e = watchtower::tick(&s, &io, NOW).await.unwrap_err();
    assert!(matches!(e, crate::error::AppError::Lock(_)), "{e:?}");
}
