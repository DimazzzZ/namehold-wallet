//! The client of a custom `namehold-relay` (`exchange_io/relay_client.rs`).
//!
//! The happy paths talk to the relay server's own request handlers
//! (`relay_server::handlers::dispatch`) behind a `mockito` server, so what the
//! client sends is what the server accepts and what it reads is what the
//! server answers. The failures are served as fixed replies: the server's
//! error body (`{"error": …}`), a proxy's HTML page, a closed port.

use std::sync::{Arc, Mutex};

use mockito::{Matcher, Server, ServerGuard};
use secp256k1::SecretKey;
use sha2::{Digest, Sha256};

use super::exchange_fixture as fx;
use crate::exchange_io::meeting::{MeetingPoint, Watchtower, NOSTR_CURSOR_PREFIX};
use crate::exchange_io::relay_client::{default_relay, RelayClient};
use crate::noncustodial::exchange::engine::{Chain, SentLog, Status};
use crate::noncustodial::exchange::relay_msg::{
    relay_pubkey_hex, sign_withdraw, Body, Envelope, Message, Offer, Side, SignedOffer, MSG_VERSION,
};
use crate::noncustodial::exchange::watch::WatchJob;
use crate::noncustodial::network::Network;
use crate::relay_server::config::Config;
use crate::relay_server::handlers;
use crate::relay_server::store::Store;

const NOW: u64 = fx::START;

/// The relay of `relay_server_tests`: regtest with a watchtower.
fn config() -> Config {
    Config::parse(
        r#"{
            "listen": "127.0.0.1:0",
            "dbPath": "relay.db",
            "networks": {
                "regtest": {
                    "node": { "url": "http://127.0.0.1:14037", "apiKey": "test" },
                    "btcSources": ["bitcoind+http://user:pass@127.0.0.1:18443"]
                },
                "testnet": {}
            }
        }"#,
    )
    .unwrap()
}

/// A relay key from a label (never a real key).
fn key(label: &str) -> SecretKey {
    SecretKey::from_byte_array(Sha256::digest(label.as_bytes()).into()).unwrap()
}

fn offer_on(k: &SecretKey, network: &str, expires_at: u64) -> SignedOffer {
    Offer {
        version: MSG_VERSION,
        network: network.into(),
        side: Side::Sell,
        price_msat_per_hns: 20_000,
        min_hns: 1_000_000,
        max_hns: 5_000_000_000,
        maker_relay_pubkey: relay_pubkey_hex(k),
        created_at: NOW,
        expires_at,
        nonce: format!("{:032x}", 7),
    }
    .sign(k)
    .unwrap()
}

fn message(from: &SecretKey, to: &SecretKey, network: &str, n: u64) -> Envelope {
    Message {
        version: MSG_VERSION,
        network: network.into(),
        offer_id: "ab".repeat(32),
        trade_id: "cd".repeat(16),
        from: relay_pubkey_hex(from),
        to: relay_pubkey_hex(to),
        sent_at: NOW + n,
        body: Body::Decline {
            reason: format!("message {n}"),
        },
    }
    .sign(from)
    .unwrap()
}

/// The relay server behind `server`: every request goes to its handlers;
/// the statuses they answered are recorded (the mock always answers 200).
struct Relay {
    statuses: Arc<Mutex<Vec<u16>>>,
    _mocks: Vec<mockito::Mock>,
}

async fn relay(server: &mut ServerGuard) -> Relay {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let statuses = Arc::new(Mutex::new(Vec::new()));
    let cfg = Arc::new(config());
    let mut mocks = Vec::new();
    for method in ["GET", "POST"] {
        let (s, st, cfg) = (store.clone(), statuses.clone(), cfg.clone());
        let mock = server
            .mock(method, Matcher::Any)
            .with_body_from_request(move |req| {
                let (path, query) = req
                    .path_and_query()
                    .split_once('?')
                    .unwrap_or((req.path_and_query(), ""));
                let body = req.utf8_lossy_body().unwrap().into_owned();
                let r = handlers::dispatch(&s, &cfg, req.method(), path, query, &body, NOW);
                st.lock().unwrap().push(r.status);
                serde_json::to_vec(&r.body).unwrap()
            })
            .create_async()
            .await;
        mocks.push(mock);
    }
    Relay {
        statuses,
        _mocks: mocks,
    }
}

impl Relay {
    fn statuses(&self) -> Vec<u16> {
        self.statuses.lock().unwrap().clone()
    }
}

// ------------------------------------------------------------ construction

#[test]
fn no_relay_is_a_default_on_any_network() {
    for n in [
        Network::Main,
        Network::Testnet,
        Network::Regtest,
        Network::Simnet,
    ] {
        assert_eq!(default_relay(n), None);
    }
}

#[test]
fn a_relay_url_must_parse_and_be_https_or_this_machine() {
    let e = RelayClient::new("not a url").err().unwrap().to_string();
    assert!(e.contains("is not a URL"), "{e}");
    let e = RelayClient::new("http://relay.example")
        .err()
        .unwrap()
        .to_string();
    assert!(e.contains("must be https, or http to this machine"), "{e}");
    assert!(RelayClient::new("https://relay.example/").is_ok());
    assert!(RelayClient::new("http://127.0.0.1:8080").is_ok());
}

// --------------------------------------------------------------- the relay

#[tokio::test]
async fn an_offer_published_is_listed_and_a_withdrawn_one_is_not() {
    let mut server = Server::new_async().await;
    let r = relay(&mut server).await;
    let client = RelayClient::new(&format!("{}/", server.url())).unwrap();
    let k = key("maker");
    let o = offer_on(&k, "regtest", NOW + 3600);

    client.publish_offer(&o).await.unwrap();
    let (listed, dropped) = client.offers("regtest", NOW).await.unwrap();
    assert_eq!(dropped, 0);
    assert_eq!(listed, vec![o.clone()]);

    client
        .withdraw_offer(&o.offer.id(), &sign_withdraw(&k, &o.offer.id()))
        .await
        .unwrap();
    let (listed, _) = client.offers("regtest", NOW).await.unwrap();
    assert!(listed.is_empty());
    assert_eq!(r.statuses(), vec![201, 200, 200, 200]);
}

/// The list is checked offer by offer: one of another network, one past its
/// expiry at the reader's clock and one that is not an offer are dropped
/// and counted, the good one is kept.
#[tokio::test]
async fn offers_that_fail_the_check_are_dropped_and_counted() {
    let k = key("maker");
    let good = offer_on(&k, "regtest", NOW + 3600);
    let other_net = offer_on(&key("other"), "testnet", NOW + 3600);
    let expiring = offer_on(&key("late"), "regtest", NOW + 10);
    let body = serde_json::json!({
        "offers": [good, other_net, expiring, {"offer": "nonsense"}],
        "now": NOW,
    });
    let mut server = Server::new_async().await;
    let _m = server
        .mock("GET", "/v1/offers?network=regtest")
        .with_body(body.to_string())
        .create_async()
        .await;
    let client = RelayClient::new(&server.url()).unwrap();
    let (listed, dropped) = client.offers("regtest", NOW + 60).await.unwrap();
    assert_eq!(listed, vec![good]);
    assert_eq!(dropped, 3);
}

#[tokio::test]
async fn the_inbox_keeps_messages_for_its_key_and_moves_the_cursor() {
    let mut server = Server::new_async().await;
    let r = relay(&mut server).await;
    let client = RelayClient::new(&server.url()).unwrap();
    let (alice, bob) = (key("alice"), key("bob"));
    let first = message(&alice, &bob, "regtest", 1);
    let second = message(&alice, &bob, "regtest", 2);

    client.send(&first).await.unwrap();
    let to = relay_pubkey_hex(&bob);
    let (got, cursor) = client.inbox(&to, "regtest", None).await.unwrap();
    assert_eq!(got, vec![first]);
    let cursor = cursor.expect("the relay names a cursor");

    client.send(&second).await.unwrap();
    let (got, next) = client.inbox(&to, "regtest", Some(&cursor)).await.unwrap();
    assert_eq!(got, vec![second]);
    assert_ne!(next.as_deref(), Some(cursor.as_str()));

    // Nothing new: the relay gives the same cursor back.
    let (got, same) = client.inbox(&to, "regtest", next.as_deref()).await.unwrap();
    assert!(got.is_empty());
    assert_eq!(same, next);
    assert!(r.statuses().iter().all(|s| (200..300).contains(s)));
}

/// What the relay hands over is checked for this key and network: a message
/// for another key or another network is dropped.
#[tokio::test]
async fn the_inbox_drops_messages_for_another_key_or_network() {
    let (alice, bob) = (key("alice"), key("bob"));
    let good = message(&alice, &bob, "regtest", 1);
    let body = serde_json::json!({
        "messages": [
            good,
            message(&alice, &key("carol"), "regtest", 2),
            message(&alice, &bob, "testnet", 3),
        ],
        "cursor": "3",
    });
    let to = relay_pubkey_hex(&bob);
    let mut server = Server::new_async().await;
    let _m = server
        .mock("GET", format!("/v1/messages?to={to}").as_str())
        .with_body(body.to_string())
        .create_async()
        .await;
    let client = RelayClient::new(&server.url()).unwrap();
    let (got, cursor) = client.inbox(&to, "regtest", None).await.unwrap();
    assert_eq!(got, vec![good]);
    assert_eq!(cursor.as_deref(), Some("3"));
}

/// A reply that names no cursor keeps the one the reader had.
#[tokio::test]
async fn an_inbox_reply_without_a_cursor_keeps_the_old_one() {
    let to = relay_pubkey_hex(&key("bob"));
    let mut server = Server::new_async().await;
    let _m = server
        .mock("GET", format!("/v1/messages?to={to}&after=9").as_str())
        .with_body(r#"{"messages":[]}"#)
        .create_async()
        .await;
    let client = RelayClient::new(&server.url()).unwrap();
    let (got, cursor) = client.inbox(&to, "regtest", Some("9")).await.unwrap();
    assert!(got.is_empty());
    assert_eq!(cursor.as_deref(), Some("9"));
}

#[tokio::test]
async fn a_watch_job_is_registered_and_its_status_read() {
    let mut server = Server::new_async().await;
    let r = relay(&mut server).await;
    let client = RelayClient::new(&server.url()).unwrap();
    let t = fx::trade();
    let job = WatchJob::from_holdings(&t.seller());

    let id = client.watch(&job).await.unwrap();
    assert_eq!(id, format!("{}-seller", t.terms.id()));
    let (status, sent) = client.watch_status(&id).await.unwrap();
    assert_eq!(status, Status::CannotCheck { chain: Chain::Hns });
    assert_eq!(sent, SentLog::default());
    assert_eq!(r.statuses(), vec![201, 200]);
}

// ---------------------------------------------- the meeting point traits

/// Through the traits the job and the commands use: the relay key is not
/// sent, and a cursor the Nostr meeting point wrote is not passed on.
#[tokio::test]
async fn the_meeting_point_and_watchtower_traits_reach_the_same_relay() {
    let mut server = Server::new_async().await;
    let r = relay(&mut server).await;
    let client = RelayClient::new(&server.url()).unwrap();
    let mp: &dyn MeetingPoint = &client;
    let (maker, taker) = (key("maker"), key("taker"));
    let o = offer_on(&maker, "regtest", NOW + 3600);

    mp.publish_offer(&o, &maker).await.unwrap();
    assert_eq!(mp.offers("regtest", NOW).await.unwrap().0, vec![o.clone()]);
    mp.withdraw_offer(&o, &sign_withdraw(&maker, &o.offer.id()), &maker)
        .await
        .unwrap();
    assert!(mp.offers("regtest", NOW).await.unwrap().0.is_empty());

    let m = message(&taker, &maker, "regtest", 1);
    mp.send(&m, &taker).await.unwrap();
    let nostr_cursor = format!("{NOSTR_CURSOR_PREFIX}{NOW}:abc");
    let (got, cursor) = mp
        .inbox(&maker, "regtest", Some(&nostr_cursor))
        .await
        .unwrap();
    assert_eq!(got, vec![m]);
    assert_eq!(cursor.as_deref(), Some("1"));

    let wt: &dyn Watchtower = &client;
    let t = fx::trade();
    let id = wt
        .watch(&WatchJob::from_holdings(&t.buyer()))
        .await
        .unwrap();
    assert_eq!(id, format!("{}-buyer", t.terms.id()));
    assert!(r.statuses().iter().all(|s| (200..300).contains(s)));
}

// ---------------------------------------------------------------- failures

/// A refusal names the path, the status and the relay's own reason.
#[tokio::test]
async fn a_refused_post_names_the_status_and_the_relays_reason() {
    let mut server = Server::new_async().await;
    let _m = server
        .mock("POST", Matcher::Any)
        .with_status(410)
        .with_body(r#"{"error":"the offer was withdrawn"}"#)
        .create_async()
        .await;
    let client = RelayClient::new(&server.url()).unwrap();
    let e = client
        .publish_offer(&offer_on(&key("m"), "regtest", NOW + 3600))
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains(&format!("relay {}", server.url())), "{e}");
    assert!(e.contains("/v1/offers: 410"), "{e}");
    assert!(e.contains("the offer was withdrawn"), "{e}");
}

/// A proxy's error page is not JSON: the status is still named.
#[tokio::test]
async fn a_refused_post_with_an_html_page_still_names_the_status() {
    let mut server = Server::new_async().await;
    let _m = server
        .mock("POST", Matcher::Any)
        .with_status(502)
        .with_body("<html><body>Bad Gateway</body></html>")
        .create_async()
        .await;
    let client = RelayClient::new(&server.url()).unwrap();
    let m = message(&key("a"), &key("b"), "regtest", 1);
    let e = client.send(&m).await.unwrap_err().to_string();
    assert!(e.contains("/v1/messages: 502"), "{e}");
    assert!(e.ends_with("refused"), "{e}");
}

#[tokio::test]
async fn a_failed_read_names_the_path_and_the_status() {
    let mut server = Server::new_async().await;
    let _m = server
        .mock("GET", Matcher::Any)
        .with_status(503)
        .create_async()
        .await;
    let client = RelayClient::new(&server.url()).unwrap();
    let e = client.offers("regtest", NOW).await.unwrap_err().to_string();
    assert!(e.contains("/v1/offers?network=regtest: HTTP 503"), "{e}");
    let e = client.watch_status("x").await.unwrap_err().to_string();
    assert!(e.contains("/v1/watch/x: HTTP 503"), "{e}");
}

#[tokio::test]
async fn a_read_that_is_not_json_is_an_error() {
    let mut server = Server::new_async().await;
    let _m = server
        .mock("GET", Matcher::Any)
        .with_body("<html>maintenance</html>")
        .create_async()
        .await;
    let client = RelayClient::new(&server.url()).unwrap();
    let e = client
        .inbox("02aa", "regtest", None)
        .await
        .unwrap_err()
        .to_string();
    assert!(e.starts_with(&format!("relay {}", server.url())), "{e}");
}

/// JSON of another shape: no list where one is expected, a job without an
/// id, a status the client cannot read.
#[tokio::test]
async fn replies_of_another_shape_are_errors() {
    let mut server = Server::new_async().await;
    let _get = server
        .mock("GET", Matcher::Any)
        .with_body(r#"{"offers":{},"messages":"none","status":"lost","sent":{}}"#)
        .create_async()
        .await;
    let _post = server
        .mock("POST", "/v1/watch")
        .with_status(201)
        .with_body("{}")
        .create_async()
        .await;
    let client = RelayClient::new(&server.url()).unwrap();
    let e = client.offers("regtest", NOW).await.unwrap_err().to_string();
    assert!(e.contains("offers is not a list"), "{e}");
    let e = client
        .inbox("02aa", "regtest", None)
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("messages is not a list"), "{e}");
    let e = client.watch_status("x").await.unwrap_err().to_string();
    assert!(e.starts_with("relay "), "{e}");
    let job = WatchJob::from_holdings(&fx::trade().seller());
    let e = client.watch(&job).await.unwrap_err().to_string();
    assert!(e.contains("watch without id"), "{e}");
}

/// A relay that runs no watchtower refuses the job; the refusal is passed on.
#[tokio::test]
async fn a_refused_watch_job_is_an_error() {
    let mut server = Server::new_async().await;
    let _m = server
        .mock("POST", "/v1/watch")
        .with_status(400)
        .with_body(r#"{"error":"this server runs no watchtower for 'regtest'"}"#)
        .create_async()
        .await;
    let client = RelayClient::new(&server.url()).unwrap();
    let job = WatchJob::from_holdings(&fx::trade().seller());
    let e = client.watch(&job).await.unwrap_err().to_string();
    assert!(e.contains("/v1/watch: 400"), "{e}");
    assert!(e.contains("runs no watchtower"), "{e}");
}

/// The status reads, the sent log does not: still an error.
#[tokio::test]
async fn a_watch_status_with_an_unreadable_sent_log_is_an_error() {
    let status = serde_json::to_value(Status::CannotCheck { chain: Chain::Hns }).unwrap();
    let mut server = Server::new_async().await;
    let _m = server
        .mock("GET", "/v1/watch/x")
        .with_body(serde_json::json!({"status": status, "sent": "nothing"}).to_string())
        .create_async()
        .await;
    let client = RelayClient::new(&server.url()).unwrap();
    let e = client.watch_status("x").await.unwrap_err().to_string();
    assert!(e.starts_with("relay "), "{e}");
}

#[tokio::test]
async fn a_relay_that_does_not_answer_is_named() {
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", closed.local_addr().unwrap());
    drop(closed);
    let client = RelayClient::new(&url).unwrap();
    let e = client.offers("regtest", NOW).await.unwrap_err().to_string();
    assert!(e.starts_with(&format!("relay {url}")), "{e}");
    let e = client.withdraw_offer("00", "00").await.unwrap_err();
    assert!(e.to_string().starts_with(&format!("relay {url}")), "{e}");
}
