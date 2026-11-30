//! The Nostr client and meeting point (`exchange_io/nostr/`) against relays
//! that answer oddly: frames that are not JSON, answers to another event or
//! subscription, a refusal without a reason, a `CLOSED` read, a relay that
//! accepts TCP and never speaks WebSocket. NIP-01 names these frames; the
//! well-behaved relay is `exchange_fake_nostr`, used in `exchange_nostr_tests`.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message as WsMessage;

use super::exchange_fake_nostr::{FakeRelay, Mode};
use crate::exchange_io::meeting::MeetingPoint;
use crate::exchange_io::nostr::client::{matches_filter, NostrClient};
use crate::exchange_io::nostr::event::{self, Event};
use crate::exchange_io::nostr::transport::{NostrMeetingPoint, OFFER_KIND};
use crate::noncustodial::exchange::relay_msg::{
    self, Body, Message, Offer, Side, SignedOffer, MSG_VERSION,
};

/// A relay that answers every text frame it gets with `script(frame)`,
/// sent as raw text frames in order, then keeps the socket open.
async fn scripted(script: fn(&Value) -> Vec<String>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            tokio::spawn(async move {
                let Ok(mut ws) = tokio_tungstenite::accept_async(tcp).await else {
                    return;
                };
                while let Some(Ok(msg)) = ws.next().await {
                    let WsMessage::Text(text) = msg else { continue };
                    let frame: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                    for out in script(&frame) {
                        if ws.send(WsMessage::Text(out.into())).await.is_err() {
                            return;
                        }
                    }
                }
            });
        }
    });
    url
}

fn client(urls: &[&str]) -> NostrClient {
    NostrClient::new(urls.iter().map(|u| u.to_string()).collect())
        .with_timeouts(Duration::from_secs(2), Duration::from_secs(2))
}

fn ev(content: &str) -> Event {
    event::sign(
        &relay_msg::new_relay_key(),
        1_800_000_000,
        7491,
        vec![],
        content.into(),
    )
}

// ------------------------------------------------------------------ client

#[test]
fn a_client_lists_the_relays_it_was_given() {
    let c = NostrClient::new(vec!["wss://a.example".into(), "wss://b.example".into()]);
    assert_eq!(c.relays(), ["wss://a.example", "wss://b.example"]);
}

#[tokio::test]
async fn no_relay_set_is_refused_before_any_connection() {
    let c = client(&[]);
    let e = c.publish(&ev("x")).await.unwrap_err().to_string();
    assert!(e.contains("no Nostr relay is set"), "{e}");
    let e = c
        .query(json!({"kinds": [7491]}))
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("no Nostr relay is set"), "{e}");
}

/// Junk and answers about another event are skipped; the answer to this
/// event counts, and a refusal without a reason reads "refused".
#[tokio::test]
async fn publish_skips_junk_and_reads_a_refusal_without_a_reason() {
    let url = scripted(|f| {
        vec![
            "not json".into(),
            json!(["NOTICE", "hello"]).to_string(),
            json!(["OK", "00".repeat(32), true, ""]).to_string(),
            json!(["OK", f[1]["id"], false, ""]).to_string(),
        ]
    })
    .await;
    let e = client(&[&url])
        .publish(&ev("x"))
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("0 of 1 relays took the event (1 needed)"), "{e}");
    assert!(e.contains(&format!("{url}: refused")), "{e}");
}

/// A read skips junk, frames of another subscription and frames of a kind
/// it does not know, and ends at `EOSE` with the events of its own.
#[tokio::test]
async fn query_skips_junk_other_subscriptions_and_unknown_frames() {
    let url = scripted(|f| {
        let sub = f[1].clone();
        let e = event::sign(
            &relay_msg::new_relay_key(),
            1_800_000_000,
            7491,
            vec![],
            "kept".into(),
        );
        vec![
            "{not json".into(),
            json!(["EVENT", "another-sub", e]).to_string(),
            json!(["NOTICE", sub, "slow down"]).to_string(),
            json!(["EVENT", sub, e]).to_string(),
            json!(["EOSE", sub]).to_string(),
        ]
    })
    .await;
    let got = client(&[&url])
        .query(json!({"kinds": [7491]}))
        .await
        .unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].content, "kept");
}

/// A relay may refuse a read (NIP-01 `CLOSED`): its reason is kept.
#[tokio::test]
async fn a_closed_read_counts_as_a_failure_with_its_reason() {
    let url =
        scripted(|f| vec![json!(["CLOSED", f[1], "auth-required: sign in"]).to_string()]).await;
    let e = client(&[&url])
        .query(json!({"kinds": [7491]}))
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("no Nostr relay answered"), "{e}");
    assert!(
        e.contains("refused the read: auth-required: sign in"),
        "{e}"
    );
}

/// A relay that takes the TCP connection and never answers the WebSocket
/// handshake is given up after the connect timeout.
#[tokio::test]
async fn a_relay_silent_in_the_handshake_times_out() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let hold = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((tcp, _)) = listener.accept().await {
            held.push(tcp);
        }
    });
    let c = NostrClient::new(vec![url.clone()])
        .with_timeouts(Duration::from_millis(200), Duration::from_secs(2));
    let e = c.publish(&ev("x")).await.unwrap_err().to_string();
    assert!(e.contains(&format!("{url}: no connection in time")), "{e}");
    hold.abort();
}

/// A server that is not a relay answers the handshake with HTTP: the error
/// is passed on as it is.
#[tokio::test]
async fn a_server_that_is_not_a_relay_is_named_with_its_answer() {
    let mut server = mockito::Server::new_async().await;
    let _m = server
        .mock("GET", "/")
        .with_status(404)
        .create_async()
        .await;
    let url = server.url().replacen("http://", "ws://", 1);
    let e = client(&[&url])
        .publish(&ev("x"))
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("404"), "{e}");
    assert!(!e.contains("refused the connection"), "{e}");
}

/// `wss://` goes through the client's TLS setup before connecting.
#[tokio::test]
async fn a_tls_relay_that_is_not_there_is_named() {
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("wss://{}", closed.local_addr().unwrap());
    drop(closed);
    let e = client(&[&url])
        .publish(&ev("x"))
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains(&format!("{url}: refused the connection")), "{e}");
}

#[test]
fn a_filter_that_is_not_an_object_or_has_an_unknown_field_matches_nothing() {
    let e = ev("x");
    assert!(matches_filter(&json!({"kinds": [7491]}), &e));
    assert!(!matches_filter(&json!([{"kinds": [7491]}]), &e));
    assert!(!matches_filter(
        &json!({"kinds": [7491], "search": "x"}),
        &e
    ));
    assert!(matches_filter(
        &json!({"until": 1_800_000_000, "limit": 1}),
        &e
    ));
    assert!(!matches_filter(&json!({"until": 1_799_999_999}), &e));
    assert!(!matches_filter(&json!({"ids": "not a list"}), &e));
}

// ----------------------------------------------------------- meeting point

fn offer_at(maker: &secp256k1::SecretKey, created_at: u64) -> SignedOffer {
    Offer {
        version: MSG_VERSION,
        network: "regtest".into(),
        side: Side::Sell,
        price_msat_per_hns: 20_000,
        min_hns: 1_000_000,
        max_hns: 10_000_000_000,
        maker_relay_pubkey: relay_msg::relay_pubkey_hex(maker),
        created_at,
        expires_at: created_at + 7 * 86_400,
        nonce: relay_msg::random_hex16(),
    }
    .sign(maker)
    .unwrap()
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// The meeting point the app builds reads the system clock: offers it
/// publishes now are listed now, sorted by id.
#[tokio::test]
async fn the_apps_meeting_point_publishes_and_lists_at_the_system_time() {
    let r = FakeRelay::start(Mode::Accept).await;
    let point = NostrMeetingPoint::new(client(&[&r.url]));
    let t = now();
    let mut offers = Vec::new();
    for _ in 0..3 {
        let k = relay_msg::new_relay_key();
        let o = offer_at(&k, t);
        point.publish_offer(&o, &k).await.unwrap();
        offers.push(o);
    }
    for e in r.events() {
        let stamped = e.created_at;
        assert!(stamped >= t && stamped <= now(), "{stamped}");
    }
    let (listed, dropped) = point.offers("regtest", now()).await.unwrap();
    offers.sort_by_key(|o| o.offer.id());
    assert_eq!((listed, dropped), (offers, 0));
}

/// An offer event without its `d` tag has no address: it is skipped, not
/// counted as a bad offer.
#[tokio::test]
async fn an_offer_event_without_an_address_is_skipped() {
    let r = FakeRelay::start(Mode::Accept).await;
    let k = relay_msg::new_relay_key();
    let o = offer_at(&k, 1_800_000_000);
    r.put(event::sign(
        &k,
        1_800_000_000,
        OFFER_KIND,
        vec![vec!["n".into(), "regtest".into()]],
        serde_json::to_string(&o).unwrap(),
    ));
    let point = NostrMeetingPoint::with_clock(client(&[&r.url]), || 1_800_000_000);
    let (listed, dropped) = point.offers("regtest", 1_800_000_000).await.unwrap();
    assert!(listed.is_empty());
    assert_eq!(dropped, 0);
}

/// A message to something that is not a public key cannot be encrypted to
/// it: nothing is sent.
#[tokio::test]
async fn a_message_to_no_public_key_is_refused_and_not_sent() {
    let r = FakeRelay::start(Mode::Accept).await;
    let from = relay_msg::new_relay_key();
    let m = Message {
        version: MSG_VERSION,
        network: "regtest".into(),
        offer_id: "ab".repeat(32),
        trade_id: "cd".repeat(16),
        from: relay_msg::relay_pubkey_hex(&from),
        to: "02".to_owned() + &"zz".repeat(32),
        sent_at: 1_800_000_000,
        body: Body::Decline { reason: "x".into() },
    }
    .sign(&from)
    .unwrap();
    let point = NostrMeetingPoint::with_clock(client(&[&r.url]), || 1_800_000_000);
    let e = point.send(&m, &from).await.unwrap_err().to_string();
    assert!(
        e.contains("the message's recipient is not a public key"),
        "{e}"
    );
    assert!(r.received().is_empty());
}

/// Two versions of one address with the same time: NIP-01 keeps the lowest
/// id, whichever it is (here an offer and its withdrawal).
#[tokio::test]
async fn of_two_versions_at_the_same_time_the_lowest_id_wins() {
    let r = FakeRelay::start(Mode::Accept).await;
    let k = relay_msg::new_relay_key();
    let o = offer_at(&k, 1_800_000_000);
    let version = |content: String| {
        event::sign(
            &k,
            1_800_000_000,
            OFFER_KIND,
            vec![
                vec!["d".into(), o.offer.id()],
                vec!["n".into(), "regtest".into()],
            ],
            content,
        )
    };
    let live = version(serde_json::to_string(&o).unwrap());
    let gone = version(json!({"withdrawn": o.offer.id()}).to_string());
    r.put(live.clone());
    r.put(gone.clone());
    let point = NostrMeetingPoint::with_clock(client(&[&r.url]), || 1_800_000_000);
    let (listed, dropped) = point.offers("regtest", 1_800_000_000).await.unwrap();
    assert_eq!(dropped, 0);
    if live.id < gone.id {
        assert_eq!(listed, vec![o]);
    } else {
        assert!(listed.is_empty());
    }
}

/// A message for another network is not handed over on this one.
#[tokio::test]
async fn the_inbox_drops_a_message_of_another_network() {
    let r = FakeRelay::start(Mode::Accept).await;
    let (a, b) = (relay_msg::new_relay_key(), relay_msg::new_relay_key());
    let m = Message {
        version: MSG_VERSION,
        network: "regtest".into(),
        offer_id: "ab".repeat(32),
        trade_id: "cd".repeat(16),
        from: relay_msg::relay_pubkey_hex(&a),
        to: relay_msg::relay_pubkey_hex(&b),
        sent_at: 1_800_000_000,
        body: Body::Decline { reason: "x".into() },
    }
    .sign(&a)
    .unwrap();
    let point = NostrMeetingPoint::with_clock(client(&[&r.url]), || 1_800_000_000);
    point.send(&m, &a).await.unwrap();
    let (got, cursor) = point.inbox(&b, "testnet", None).await.unwrap();
    assert!(got.is_empty());
    assert_eq!(cursor, None);
    let (got, _) = point.inbox(&b, "regtest", None).await.unwrap();
    assert_eq!(got, vec![m]);
}
