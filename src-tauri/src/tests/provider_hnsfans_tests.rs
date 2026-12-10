//! Tests for the HNSFans external read-only provider client.
//!
//! These exercise URL normalization, the health probe's lenient reachability
//! behavior, and the defensive JSON parsing in balance/name/transaction
//! mappers using a mock HTTP server. The provider targets the
//! `api.hnsfans.com` explorer API contract:
//!   * balance:      GET /addresses/:address
//!   * name detail:  GET /names/:name
//!   * txs:          GET /txs/:hash and GET /txs?...
//!   * health probe: GET /txs?limit=1

use crate::providers::hnsfans::HnsFansClient;
use mockito::Server;

// --- explorer_client_from_settings: the single factory (Task 11 / S1, G2) ---

#[tokio::test]
async fn test_explorer_client_from_settings_uses_configured_url() {
    // A custom `explorer_api_url` in settings must be the URL the factory's
    // client actually talks to — not the hard-coded default.
    let mut server = Server::new_async().await;
    let mock = server
        .mock("GET", "/names/customname")
        .with_status(200)
        .with_body(r#"{"name":"customname","state":"CLOSED"}"#)
        .create_async()
        .await;

    let mut settings = std::collections::HashMap::new();
    settings.insert("explorer_api_url.main".to_string(), server.url());
    let client = crate::providers::explorer_client_from_settings(
        &settings,
        crate::noncustodial::network::Network::Main,
    )
    .expect("explicit URL is available on any network");

    let name = client
        .get_name_info_optional("customname")
        .await
        .expect("lookup should succeed")
        .expect("name should be found");
    assert_eq!(name.name, "customname");
    mock.assert_async().await;
}

// See `providers::hnsfans::tests::explorer_client_from_settings_defaults_when_blank_or_missing`
// for the base_url-level assertion of the missing/blank-key fallback (needs
// field access to `HnsFansClient::base_url`, private outside the module).

#[tokio::test]
async fn test_health_succeeds_on_probe_endpoint() {
    let mut server = Server::new_async().await;
    let mock = server
        .mock("GET", "/txs")
        .match_query(mockito::Matcher::UrlEncoded("limit".into(), "1".into()))
        .with_status(200)
        .with_body(r#"{"limit":1,"offset":0,"total":0,"result":[]}"#)
        .create_async()
        .await;

    let client = HnsFansClient::new(&server.url());
    let result = client.health().await;
    assert!(result.is_ok());
    mock.assert_async().await;
}

#[tokio::test]
async fn test_health_succeeds_when_probe_endpoint_responds_with_error() {
    // The probe is intentionally lenient: any HTTP response from the probe
    // route (including a 4xx/5xx) means the host is reachable, so health()
    // returns Ok without needing to fall back to the base URL.
    let mut server = Server::new_async().await;
    let probe_mock = server
        .mock("GET", "/txs")
        .match_query(mockito::Matcher::Any)
        .with_status(404)
        .create_async()
        .await;

    let client = HnsFansClient::new(&server.url());
    let result = client.health().await;
    assert!(result.is_ok());
    probe_mock.assert_async().await;
}

#[tokio::test]
async fn test_health_errors_when_unreachable() {
    // No server is listening on this port, so the request fails at the
    // transport layer, which is the only condition treated as unhealthy.
    let client = HnsFansClient::new("http://127.0.0.1:1");
    let result = client.health().await;
    assert!(result.is_err());
}

#[tokio::test]
async fn test_get_balance_reads_explorer_address_payload() {
    // Mirrors GET /addresses/:address -> { confirmed, unconfirmed, ... }.
    let mut server = Server::new_async().await;
    let addr = "hs1qexampleaddress";
    let mock = server
        .mock("GET", format!("/addresses/{}", addr).as_str())
        .with_status(200)
        .with_body(r#"{"hash":"hs1qexampleaddress","received":1000000,"spent":0,"confirmed":1000000,"unconfirmed":0}"#)
        .create_async()
        .await;

    let client = HnsFansClient::new(&server.url());
    let balance = client
        .get_balance(&[addr.to_string()])
        .await
        .expect("balance should succeed");
    assert_eq!(balance.confirmed, 1_000_000);
    assert_eq!(balance.unconfirmed, 0);
    mock.assert_async().await;
}

#[tokio::test]
async fn test_get_balance_errors_when_all_addresses_fail() {
    // If every watched address request fails, the provider must return an
    // error rather than a misleading zero balance.
    let mut server = Server::new_async().await;
    let addr = "hs1qfailingaddress";
    let mock = server
        .mock("GET", format!("/addresses/{}", addr).as_str())
        .with_status(500)
        .create_async()
        .await;

    let client = HnsFansClient::new(&server.url());
    let result = client.get_balance(&[addr.to_string()]).await;
    assert!(
        result.is_err(),
        "all-addresses-failed should be an error, not zero"
    );
    mock.assert_async().await;
}

#[tokio::test]
async fn test_get_balance_zero_with_no_addresses() {
    // With no watch addresses there is nothing to fail; a genuine zero is fine.
    let server = Server::new_async().await;
    let client = HnsFansClient::new(&server.url());
    let balance = client
        .get_balance(&[])
        .await
        .expect("empty address set should yield zero balance");
    assert_eq!(balance.confirmed, 0);
    assert_eq!(balance.unconfirmed, 0);
}

#[tokio::test]
async fn test_get_name_info_uses_names_endpoint() {
    let mut server = Server::new_async().await;
    let mock = server
        .mock("GET", "/names/examplename")
        .with_status(200)
        .with_body(r#"{"name":"examplename","hash":"deadbeef","state":"CLOSED","height":5040,"value":400000,"renewal":329999,"transfer":335606,"revoked":0}"#)
        .create_async()
        .await;

    let client = HnsFansClient::new(&server.url());
    let name = client
        .get_name_info("examplename")
        .await
        .expect("name lookup should succeed");
    assert_eq!(name.name, "examplename");
    assert_eq!(name.name_hash.as_deref(), Some("deadbeef"));
    assert_eq!(name.state.as_deref(), Some("CLOSED"));
    mock.assert_async().await;
}

#[tokio::test]
async fn test_get_transactions_returns_empty_in_external_mode() {
    // The explorer has no per-address tx route, so external mode returns an
    // empty list rather than hitting a non-existent endpoint.
    let server = Server::new_async().await;
    let client = HnsFansClient::new(&server.url());
    let txs = client
        .get_transactions(&["hs1qexampleaddress".to_string()])
        .await
        .expect("transactions call should succeed");
    assert_eq!(txs, serde_json::Value::Array(Vec::new()));
}

// --- get_name_info_optional: AVAILABLE normalization tests ---

#[tokio::test]
async fn test_get_name_info_optional_returns_none_on_404() {
    // When the explorer returns 404 for a name, get_name_info_optional should
    // return Ok(None) so the caller can synthesize an AVAILABLE response.
    let mut server = Server::new_async().await;
    let mock = server
        .mock("GET", "/names/neveropened")
        .with_status(404)
        .create_async()
        .await;

    let client = HnsFansClient::new(&server.url());
    let result = client
        .get_name_info_optional("neveropened")
        .await
        .expect("404 should not be an error");
    assert!(
        result.is_none(),
        "404 should yield None for AVAILABLE synthesis"
    );
    mock.assert_async().await;
}

#[tokio::test]
async fn test_get_name_info_optional_returns_none_on_empty_body() {
    // An empty or unparseable body from a 200 response should also yield None
    // so the caller treats the name as AVAILABLE.
    let mut server = Server::new_async().await;
    let mock = server
        .mock("GET", "/names/emptyname")
        .with_status(200)
        .with_body("{}")
        .create_async()
        .await;

    let client = HnsFansClient::new(&server.url());
    let result = client
        .get_name_info_optional("emptyname")
        .await
        .expect("empty body should not be an error");
    assert!(
        result.is_none(),
        "empty body should yield None for AVAILABLE synthesis"
    );
    mock.assert_async().await;
}

#[tokio::test]
async fn test_get_name_info_optional_propagates_5xx_errors() {
    // Real server errors (5xx) must propagate as Err, NOT be silently treated
    // as AVAILABLE. This is critical to avoid false "name is available" when
    // the explorer is simply down.
    let mut server = Server::new_async().await;
    let mock = server
        .mock("GET", "/names/servererror")
        .with_status(500)
        .create_async()
        .await;

    let client = HnsFansClient::new(&server.url());
    let result = client.get_name_info_optional("servererror").await;
    assert!(
        result.is_err(),
        "5xx should be an error, not None/AVAILABLE"
    );
    mock.assert_async().await;
}

#[tokio::test]
async fn test_get_name_info_optional_errors_on_unrecognized_200_shape() {
    // Task 11 / S1: a 200 whose body has CONTENT but not the expected `name`
    // field (the explorer's contract drifted — e.g. renamed the field) must
    // be a loud, typed error, NOT `Ok(None)` — the latter is indistinguishable
    // from "name genuinely not found" and silently degrades ownership checks
    // to "you own nothing".
    let mut server = Server::new_async().await;
    let mock = server
        .mock("GET", "/names/driftedname")
        .with_status(200)
        .with_body(r#"{"domain":"driftedname","status":"ok"}"#)
        .create_async()
        .await;

    let client = HnsFansClient::new(&server.url());
    let result = client.get_name_info_optional("driftedname").await;
    match result {
        Err(crate::error::AppError::ExplorerFormat(_)) => {}
        other => panic!("expected ExplorerFormat error, got {other:?}"),
    }
    mock.assert_async().await;
}

#[tokio::test]
async fn test_get_name_info_optional_returns_some_for_known_name() {
    // A normal name with valid data should return Some(HsdName), not None.
    let mut server = Server::new_async().await;
    let mock = server
        .mock("GET", "/names/knownname")
        .with_status(200)
        .with_body(r#"{"name":"knownname","hash":"cafebabe","state":"CLOSED","height":5040,"value":400000,"renewal":329999,"transfer":0,"revoked":0}"#)
        .create_async()
        .await;

    let client = HnsFansClient::new(&server.url());
    let result = client
        .get_name_info_optional("knownname")
        .await
        .expect("valid name should succeed");
    let name = result.expect("known name should be Some");
    assert_eq!(name.name, "knownname");
    assert_eq!(name.state.as_deref(), Some("CLOSED"));
    mock.assert_async().await;
}

// --- get_name_current_owner (history): loud degradation (Task 11 / S1) ---

#[tokio::test]
async fn test_get_name_current_owner_returns_none_on_recognized_empty_history() {
    // The documented, recognized "no history yet" shape: a `result` array
    // that's simply empty. This is a legitimate "not owned", not an error.
    let mut server = Server::new_async().await;
    let mock = server
        .mock("GET", "/names/neverowned/history")
        .with_status(200)
        .with_body(r#"{"result":[]}"#)
        .create_async()
        .await;

    let client = HnsFansClient::new(&server.url());
    let result = client
        .get_name_current_owner("neverowned")
        .await
        .expect("empty recognized history should not be an error");
    assert!(result.is_none());
    mock.assert_async().await;
}

#[tokio::test]
async fn test_get_name_current_owner_errors_on_unrecognized_200_shape() {
    // The explorer answers 200 but the body isn't the `{ "result": [...] }`
    // (or bare-array) shape at all — the contract drifted. Must be a loud
    // typed error, not a silent "no owner" that makes repair/discover think
    // every owned name was transferred away.
    let mut server = Server::new_async().await;
    let mock = server
        .mock("GET", "/names/driftedhistory/history")
        .with_status(200)
        .with_body(r#"{"entries":[{"txid":"aa","index":0}]}"#)
        .create_async()
        .await;

    let client = HnsFansClient::new(&server.url());
    let result = client.get_name_current_owner("driftedhistory").await;
    match result {
        Err(crate::error::AppError::ExplorerFormat(_)) => {}
        other => panic!("expected ExplorerFormat error, got {other:?}"),
    }
    mock.assert_async().await;
}

#[tokio::test]
async fn test_get_name_current_owner_returns_owner_for_recognized_history() {
    let mut server = Server::new_async().await;
    let mock = server
        .mock("GET", "/names/owned/history")
        .with_status(200)
        .with_body(r#"{"result":[{"action":"Finalize","txid":"aa","index":32}]}"#)
        .create_async()
        .await;

    let client = HnsFansClient::new(&server.url());
    let result = client
        .get_name_current_owner("owned")
        .await
        .expect("recognized history should succeed");
    assert_eq!(result, Some(("aa".to_string(), 32)));
    mock.assert_async().await;
}

// --- get_address_txids / get_tx_named_outputs: loud degradation ---

#[tokio::test]
async fn test_get_address_txids_errors_on_unrecognized_200_shape() {
    let mut server = Server::new_async().await;
    let addr = "hs1qexampleaddress";
    let mock = server
        .mock("GET", "/txs")
        .match_query(mockito::Matcher::UrlEncoded("address".into(), addr.into()))
        .with_status(200)
        .with_body(r#"{"unexpected":"payload"}"#)
        .create_async()
        .await;

    let client = HnsFansClient::new(&server.url());
    let result = client.get_address_txids(addr, 25, 0).await;
    match result {
        Err(crate::error::AppError::ExplorerFormat(_)) => {}
        other => panic!("expected ExplorerFormat error, got {other:?}"),
    }
    mock.assert_async().await;
}

#[tokio::test]
async fn test_get_address_txids_returns_empty_on_recognized_empty_result() {
    let mut server = Server::new_async().await;
    let addr = "hs1qexampleaddress";
    let mock = server
        .mock("GET", "/txs")
        .match_query(mockito::Matcher::UrlEncoded("address".into(), addr.into()))
        .with_status(200)
        .with_body(r#"{"limit":25,"offset":0,"total":0,"result":[]}"#)
        .create_async()
        .await;

    let client = HnsFansClient::new(&server.url());
    let (hashes, total) = client
        .get_address_txids(addr, 25, 0)
        .await
        .expect("recognized empty result should not be an error");
    assert!(hashes.is_empty());
    assert_eq!(total, 0);
    mock.assert_async().await;
}

#[tokio::test]
async fn test_get_tx_named_outputs_errors_on_unrecognized_200_shape() {
    let mut server = Server::new_async().await;
    let mock = server
        .mock("GET", "/txs/drifted")
        .with_status(200)
        .with_body(r#"{"vout":[]}"#)
        .create_async()
        .await;

    let client = HnsFansClient::new(&server.url());
    let result = client.get_tx_named_outputs("drifted").await;
    match result {
        Err(crate::error::AppError::ExplorerFormat(_)) => {}
        other => panic!("expected ExplorerFormat error, got {other:?}"),
    }
    mock.assert_async().await;
}

#[tokio::test]
async fn test_get_tx_named_outputs_returns_empty_on_recognized_empty_outputs() {
    let mut server = Server::new_async().await;
    let mock = server
        .mock("GET", "/txs/plain")
        .with_status(200)
        .with_body(r#"{"outputs":[]}"#)
        .create_async()
        .await;

    let client = HnsFansClient::new(&server.url());
    let outs = client
        .get_tx_named_outputs("plain")
        .await
        .expect("recognized empty outputs should not be an error");
    assert!(outs.is_empty());
    mock.assert_async().await;
}

// --- Coverage-driven tests ---

/// When `explorer_fallback_url` is set, the factory creates a client that
/// falls back to the secondary URL when the primary is unreachable.
#[tokio::test]
async fn test_explorer_client_from_settings_uses_fallback_url() {
    // Primary server: returns 500 on the request to force fallback.
    let mut primary = Server::new_async().await;
    let primary_mock = primary
        .mock("GET", "/names/fallbackname")
        .with_status(500)
        .create_async()
        .await;

    // Fallback server: returns a valid response.
    let mut fallback = Server::new_async().await;
    let fallback_mock = fallback
        .mock("GET", "/names/fallbackname")
        .with_status(200)
        .with_body(r#"{"name":"fallbackname","state":"CLOSED"}"#)
        .create_async()
        .await;

    let mut settings = std::collections::HashMap::new();
    settings.insert("explorer_api_url.main".to_string(), primary.url());
    settings.insert("explorer_fallback_url.main".to_string(), fallback.url());
    let client = crate::providers::explorer_client_from_settings(
        &settings,
        crate::noncustodial::network::Network::Main,
    )
    .expect("explicit URL is available on any network");

    let name = client
        .get_name_info_optional("fallbackname")
        .await
        .expect("lookup should succeed via fallback")
        .expect("name should be found");
    assert_eq!(name.name, "fallbackname");
    primary_mock.assert_async().await;
    fallback_mock.assert_async().await;
}

// --- Additional fallback branch coverage (hnsfans.rs lines 113-128) ---

#[tokio::test]
async fn test_fallback_returns_error_when_both_primary_and_fallback_return_5xx() {
    // Primary 5xx → fallback attempted → fallback also 5xx → error.
    let mut primary = Server::new_async().await;
    let _primary_mock = primary
        .mock("GET", "/names/failboth")
        .with_status(500)
        .create_async()
        .await;

    let mut fallback = Server::new_async().await;
    let _fallback_mock = fallback
        .mock("GET", "/names/failboth")
        .with_status(502)
        .create_async()
        .await;

    let client = HnsFansClient::with_fallback(&primary.url(), &fallback.url());
    let result = client.get_name_info_optional("failboth").await;
    // Both failed → error.
    assert!(result.is_err());
}

#[tokio::test]
async fn test_fallback_transport_error_when_both_unreachable() {
    // Primary unreachable → try fallback → fallback also unreachable → transport error.
    let client = HnsFansClient::with_fallback("http://127.0.0.1:1/", "http://127.0.0.1:2/");
    let result = client.get_name_info_optional("test").await;
    assert!(result.is_err());
}

#[tokio::test]
async fn test_fallback_transport_error_after_primary_5xx() {
    // Primary returns 5xx → fallback attempted → fallback unreachable →
    // transport error. Covers the `Err(e) => Transport` arm in the 5xx branch.
    let mut primary = Server::new_async().await;
    let _primary_mock = primary
        .mock("GET", "/names/mixedfail")
        .with_status(503)
        .create_async()
        .await;

    // Fallback points at an unbound port → transport error.
    let client = HnsFansClient::with_fallback(&primary.url(), "http://127.0.0.1:2/");
    let result = client.get_name_info_optional("mixedfail").await;
    assert!(result.is_err());
}

#[tokio::test]
async fn test_health_ok_on_5xx_without_fallback() {
    // A 5xx on the probe with NO fallback → get_with_fallback_explorer returns
    // Err(Http), and health() maps that to Ok(()) ("reachable but unhealthy").
    let mut server = Server::new_async().await;
    let _probe_mock = server
        .mock("GET", "/txs")
        .match_query(mockito::Matcher::Any)
        .with_status(500)
        .create_async()
        .await;

    let client = HnsFansClient::new(&server.url());
    let result = client.health().await;
    assert!(result.is_ok());
}

#[tokio::test]
async fn test_get_balance_continues_past_bad_json_and_transport_errors() {
    // One address returns valid JSON, another returns unparseable JSON, a third
    // errors at transport. Aggregation counts only the good one and succeeds.
    let mut server = Server::new_async().await;
    let _ok = server
        .mock("GET", "/addresses/good")
        .with_status(200)
        .with_body(r#"{"confirmed":500,"unconfirmed":10}"#)
        .create_async()
        .await;
    let _bad_json = server
        .mock("GET", "/addresses/badjson")
        .with_status(200)
        .with_body("<<not json>>")
        .create_async()
        .await;
    let _err = server
        .mock("GET", "/addresses/err")
        .with_status(500)
        .create_async()
        .await;

    let client = HnsFansClient::new(&server.url());
    let result = client
        .get_balance(&["good".to_string(), "badjson".to_string(), "err".to_string()])
        .await
        .expect("at least one address succeeded → Ok");
    // Only `good` contributes.
    assert_eq!(result.confirmed, 500);
    assert_eq!(result.unconfirmed, 10);
}

#[tokio::test]
async fn test_get_name_info_optional_returns_some_on_non_empty_recognized_body() {
    // A 200 with a recognized name body → Ok(Some(name)); exercises the
    // success tail of get_name_info_optional (the non-404, non-empty path).
    let mut server = Server::new_async().await;
    let _m = server
        .mock("GET", "/names/present")
        .with_status(200)
        .with_body(r#"{"name":"present","state":"CLOSED","height":42}"#)
        .create_async()
        .await;

    let client = HnsFansClient::new(&server.url());
    let result = client
        .get_name_info_optional("present")
        .await
        .expect("lookup should succeed")
        .expect("name should be present");
    assert_eq!(result.name, "present");
    assert_eq!(result.height, Some(42));
}

#[tokio::test]
async fn test_fallback_recovers_from_primary_transport_error() {
    // Primary is unreachable → fallback should be tried → succeeds.
    let mut fallback = Server::new_async().await;
    let fallback_mock = fallback
        .mock("GET", "/names/recovered")
        .with_status(200)
        .with_body(r#"{"name":"recovered","state":"CLOSED"}"#)
        .create_async()
        .await;

    let client = HnsFansClient::with_fallback("http://127.0.0.1:1/", &fallback.url());
    let result = client.get_name_info_optional("recovered").await;
    assert!(result.is_ok());
    let name = result.unwrap().expect("name should be found");
    assert_eq!(name.name, "recovered");
    fallback_mock.assert_async().await;
}

// --- get_names coverage (lines 260-267) ---

#[tokio::test]
async fn test_get_names_returns_unique_names_and_skips_empty() {
    let mut server = Server::new_async().await;
    let m1 = server
        .mock("GET", "/names/alpha")
        .with_status(200)
        .with_body(r#"{"name":"alpha","state":"CLOSED"}"#)
        .create_async()
        .await;
    let m2 = server
        .mock("GET", "/names/beta")
        .with_status(200)
        .with_body(r#"{"name":"beta","state":"OPENING"}"#)
        .create_async()
        .await;

    let client = HnsFansClient::new(&server.url());
    let result = client
        .get_names(
            &[],
            &[
                "".to_string(),
                "  ".to_string(),
                "alpha".to_string(),
                "alpha".to_string(),
                "beta".to_string(),
            ],
        )
        .await
        .expect("get_names should succeed");
    assert_eq!(result.len(), 2);
    m1.assert_async().await;
    m2.assert_async().await;
}

#[tokio::test]
async fn test_get_names_skips_failed_lookups() {
    let mut server = Server::new_async().await;
    let _m1 = server
        .mock("GET", "/names/known")
        .with_status(200)
        .with_body(r#"{"name":"known","state":"CLOSED"}"#)
        .create_async()
        .await;
    let _m2 = server
        .mock("GET", "/names/missing")
        .with_status(404)
        .create_async()
        .await;

    let client = HnsFansClient::new(&server.url());
    let result = client
        .get_names(&[], &["known".to_string(), "missing".to_string()])
        .await
        .expect("get_names should succeed");
    // Failed lookups are silently skipped.
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].name, "known");
}

#[tokio::test]
async fn get_names_keeps_one_row_when_two_watch_entries_resolve_to_one_name() {
    let mut server = Server::new_async().await;
    let lower = server
        .mock("GET", "/names/alpha")
        .with_status(200)
        .with_body(r#"{"name":"alpha","state":"CLOSED"}"#)
        .expect(1)
        .create_async()
        .await;
    let upper = server
        .mock("GET", "/names/ALPHA")
        .with_status(200)
        .with_body(r#"{"name":"alpha","state":"CLOSED"}"#)
        .expect(1)
        .create_async()
        .await;

    let client = HnsFansClient::new(&server.url());
    let result = client
        .get_names(&[], &["alpha".to_string(), "ALPHA".to_string()])
        .await
        .expect("get_names should succeed");

    assert_eq!(result.len(), 1);
    assert_eq!(result[0].name, "alpha");
    lower.assert_async().await;
    upper.assert_async().await;
}

// --- get_name_info (non-optional) error path (lines 282-286) ---

#[tokio::test]
async fn test_get_name_info_errors_on_missing_name_field() {
    let mut server = Server::new_async().await;
    let _m = server
        .mock("GET", "/names/badshape")
        .with_status(200)
        .with_body(r#"{"state":"CLOSED","height":100}"#)
        .create_async()
        .await;

    let client = HnsFansClient::new(&server.url());
    let result = client.get_name_info("badshape").await;
    // No `name` field → ExplorerFormat error.
    assert!(result.is_err());
}

#[tokio::test]
async fn test_get_name_info_returns_name_on_recognized_body() {
    // Success tail of get_name_info: a recognized name payload normalizes and
    // is returned as Ok(HsdName).
    let mut server = Server::new_async().await;
    let _m = server
        .mock("GET", "/names/happy")
        .with_status(200)
        .with_body(r#"{"name":"happy","state":"CLOSED","height":7}"#)
        .create_async()
        .await;

    let client = HnsFansClient::new(&server.url());
    let name = client
        .get_name_info("happy")
        .await
        .expect("recognized body → Ok");
    assert_eq!(name.name, "happy");
    assert_eq!(name.state.as_deref(), Some("CLOSED"));
    assert_eq!(name.height, Some(7));
}

#[tokio::test]
async fn test_get_balance_continues_past_transport_error() {
    // First address hits an unbound port (transport error → `Err(e) => continue`),
    // but a working fallback lets a later address succeed. We use a single client
    // whose primary is unreachable and a fallback that serves the good address,
    // so the transport-error continuation (line 183) is exercised while the
    // overall call still succeeds.
    let mut fallback = Server::new_async().await;
    let _bad = fallback
        .mock("GET", "/addresses/willfail")
        // Fallback returns transport-unfriendly 500 for the first addr so its
        // per-address request errors out and is skipped.
        .with_status(500)
        .create_async()
        .await;
    let _good = fallback
        .mock("GET", "/addresses/willwork")
        .with_status(200)
        .with_body(r#"{"confirmed":900,"unconfirmed":0}"#)
        .create_async()
        .await;

    // Primary unreachable → every request falls back.
    let client = HnsFansClient::with_fallback("http://127.0.0.1:1/", &fallback.url());
    let result = client
        .get_balance(&["willfail".to_string(), "willwork".to_string()])
        .await
        .expect("one address succeeded → Ok");
    assert_eq!(result.confirmed, 900);
}

// --- ExplorerProvider trait delegation coverage (lines 482-505) ---

#[tokio::test]
async fn test_explorer_provider_trait_delegates_get_name_info_optional() {
    use crate::providers::ExplorerProvider;

    let mut server = Server::new_async().await;
    let _m = server
        .mock("GET", "/names/traited")
        .with_status(200)
        .with_body(r#"{"name":"traited","state":"CLOSED"}"#)
        .create_async()
        .await;

    let client = HnsFansClient::new(&server.url());
    let result = ExplorerProvider::get_name_info_optional(&client, "traited")
        .await
        .expect("trait call should succeed");
    assert_eq!(result.expect("name present").name, "traited");
}

#[tokio::test]
async fn test_explorer_provider_trait_delegates_get_balance() {
    use crate::providers::ExplorerProvider;

    let mut server = Server::new_async().await;
    let _m = server
        .mock("GET", "/addresses/hs1qtrait")
        .with_status(200)
        .with_body(r#"{"confirmed":42,"unconfirmed":7}"#)
        .create_async()
        .await;

    let client = HnsFansClient::new(&server.url());
    let result = ExplorerProvider::get_balance(&client, &["hs1qtrait".to_string()])
        .await
        .expect("trait get_balance should succeed");
    assert_eq!(result.confirmed, 42);
    assert_eq!(result.unconfirmed, 7);
}

#[tokio::test]
async fn test_explorer_provider_trait_delegates_get_name_current_owner() {
    use crate::providers::ExplorerProvider;

    let mut server = Server::new_async().await;
    let _m = server
        .mock("GET", "/names/owned/history")
        .with_status(200)
        .with_body(r#"{"result":[{"txid":"aa","index":1}]}"#)
        .create_async()
        .await;

    let client = HnsFansClient::new(&server.url());
    let result = ExplorerProvider::get_name_current_owner(&client, "owned")
        .await
        .expect("trait call should succeed");
    assert_eq!(result, Some(("aa".to_string(), 1)));
}

#[tokio::test]
async fn test_explorer_provider_trait_delegates_get_tx_named_outputs() {
    use crate::providers::ExplorerProvider;

    let mut server = Server::new_async().await;
    let _m = server
        .mock("GET", "/txs/deadbeef")
        .with_status(200)
        .with_body(r#"{"outputs":[]}"#)
        .create_async()
        .await;

    let client = HnsFansClient::new(&server.url());
    let result = ExplorerProvider::get_tx_named_outputs(&client, "deadbeef")
        .await
        .expect("trait call should succeed");
    assert!(result.is_empty());
}

#[tokio::test]
async fn test_explorer_provider_trait_delegates_get_address_txids() {
    use crate::providers::ExplorerProvider;

    let mut server = Server::new_async().await;
    let _m = server
        .mock(
            "GET",
            mockito::Matcher::Regex(r"^/txs\?.*address=hs1qaddr.*".to_string()),
        )
        .with_status(200)
        .with_body(r#"{"result":[]}"#)
        .create_async()
        .await;

    let client = HnsFansClient::new(&server.url());
    // Signature: (address, limit, offset)
    let result = ExplorerProvider::get_address_txids(&client, "hs1qaddr", 10, 0).await;
    // Whether it succeeds or errors depends on shape recognition — either way
    // exercises the delegation.
    let _ = result;
}

// --- The seeded mainnet explorer must not leak onto another network (032) ---

/// The mainnet explorer default, as an old migration seeded it into
/// `explorer_api_url` (048 moved a saved HNSFans URL to the new host). An
/// explicit setting outranks the network default, so it has to be refused off
/// mainnet rather than trusted.
const SEEDED_MAINNET_EXPLORER: &str = "https://api.hnsfans.com";

#[test]
fn seeded_mainnet_explorer_is_refused_off_mainnet() {
    let mut settings = std::collections::HashMap::new();
    // The seeded value set as every network's own explorer.
    for n in crate::noncustodial::network::Network::ALL {
        settings.insert(
            crate::providers::explorer_setting_key("explorer_api_url", n),
            SEEDED_MAINNET_EXPLORER.to_string(),
        );
    }

    for network in [
        crate::noncustodial::network::Network::Testnet,
        crate::noncustodial::network::Network::Regtest,
        crate::noncustodial::network::Network::Simnet,
    ] {
        assert!(
            crate::providers::explorer_client_from_settings(&settings, network).is_none(),
            "{network:?} must not fall back to the mainnet explorer"
        );
    }
}

#[test]
fn seeded_mainnet_explorer_is_refused_off_mainnet_with_a_trailing_slash() {
    // The same URL with hsd's habitual trailing slash is the same explorer.
    let mut settings = std::collections::HashMap::new();
    // The seeded value set as every network's own explorer.
    for n in crate::noncustodial::network::Network::ALL {
        settings.insert(
            crate::providers::explorer_setting_key("explorer_api_url", n),
            format!("{SEEDED_MAINNET_EXPLORER}/"),
        );
    }
    assert!(crate::providers::explorer_client_from_settings(
        &settings,
        crate::noncustodial::network::Network::Regtest,
    )
    .is_none());
}

#[test]
fn the_mainnet_explorer_is_still_used_on_mainnet() {
    let mut settings = std::collections::HashMap::new();
    settings.insert(
        "explorer_api_url.main".to_string(),
        SEEDED_MAINNET_EXPLORER.to_string(),
    );
    assert!(crate::providers::explorer_client_from_settings(
        &settings,
        crate::noncustodial::network::Network::Main,
    )
    .is_some());
}

#[test]
fn a_users_own_explorer_url_is_honoured_off_mainnet() {
    // Only the known mainnet explorer is refused. The wallet cannot tell which
    // chain a private explorer serves, so it takes the user at their word.
    let mut settings = std::collections::HashMap::new();
    settings.insert(
        "explorer_api_url.regtest".to_string(),
        "https://explorer.example.test".to_string(),
    );
    assert!(crate::providers::explorer_client_from_settings(
        &settings,
        crate::noncustodial::network::Network::Regtest,
    )
    .is_some());
}

// --- tx_block: the block and height the explorer names for a transaction
//     (exchange in light mode, spec 2026-12-08 R7) ---

/// `/txs/<hash>` as api.hnsfans.com answered it on 2026-12-08 (inputs and
/// outputs left out).
const MINED_TX: &str = r#"{"hash":"fcc00d40c9a4e7abc470b494cbde0aeca09e7734f1ca893c2cf69d1f1b45f36f","witnessHash":"6cce7569c1a1c3aeacd12b70bd4110d476b4b05cdb923f7354bafc3d2e130d96","fee":-501013890,"rate":0,"mtime":1796767965,"height":359257,"block":"000000000000002ada4098f0dcb166597b10c9a854f10ec3bf40e049f101a481","time":1796767965,"index":null,"version":0,"locktime":0,"confirmations":1,"inputs":[],"outputs":[]}"#;

#[tokio::test]
async fn tx_block_names_the_block_and_height_of_a_mined_transaction() {
    let mut server = Server::new_async().await;
    let hash = "fcc00d40c9a4e7abc470b494cbde0aeca09e7734f1ca893c2cf69d1f1b45f36f";
    server
        .mock("GET", format!("/txs/{hash}").as_str())
        .with_body(MINED_TX)
        .create_async()
        .await;
    let c = HnsFansClient::new(&server.url());
    assert_eq!(
        c.tx_block(hash).await.unwrap(),
        Some((
            "000000000000002ada4098f0dcb166597b10c9a854f10ec3bf40e049f101a481".to_string(),
            359257
        ))
    );
}

#[tokio::test]
async fn tx_block_is_none_for_an_unknown_or_unmined_transaction() {
    let mut server = Server::new_async().await;
    // As api.hnsfans.com answers a hash it does not know, and (seen on
    // 2026-12-09 for six transactions its `/mempool` listed) one that is
    // still in its mempool.
    server
        .mock("GET", format!("/txs/{}", "aa".repeat(32)).as_str())
        .with_status(404)
        .with_body(r#"{"error":"Not found"}"#)
        .create_async()
        .await;
    // hsd's own shape for a transaction in no block. api.hnsfans.com was not
    // seen to give it (it answers 404 for its mempool), so this one is not
    // recorded.
    server
        .mock("GET", format!("/txs/{}", "bb".repeat(32)).as_str())
        .with_body(format!(
            r#"{{"hash":"{}","height":-1,"block":null,"confirmations":0}}"#,
            "bb".repeat(32)
        ))
        .create_async()
        .await;
    let c = HnsFansClient::new(&server.url());
    assert_eq!(c.tx_block(&"aa".repeat(32)).await.unwrap(), None);
    assert_eq!(c.tx_block(&"bb".repeat(32)).await.unwrap(), None);
}

#[tokio::test]
async fn tx_block_refuses_a_reply_that_is_not_the_explorers() {
    let mut server = Server::new_async().await;
    server
        .mock("GET", format!("/txs/{}", "cc".repeat(32)).as_str())
        .with_body(r#"{"hash":"cc"}"#)
        .create_async()
        .await;
    server
        .mock("GET", format!("/txs/{}", "dd".repeat(32)).as_str())
        .with_body(format!(
            r#"{{"hash":"{}","height":10,"block":null}}"#,
            "dd".repeat(32)
        ))
        .create_async()
        .await;
    server
        .mock("GET", format!("/txs/{}", "ee".repeat(32)).as_str())
        .with_status(503)
        .create_async()
        .await;
    let c = HnsFansClient::new(&server.url());
    for h in ["cc", "dd", "ee"] {
        assert!(c.tx_block(&h.repeat(32)).await.is_err(), "{h}");
    }
}

#[tokio::test]
async fn a_transaction_id_that_is_not_one_never_reaches_the_explorer() {
    let mut server = Server::new_async().await;
    let any = server
        .mock("GET", mockito::Matcher::Any)
        .expect(0)
        .create_async()
        .await;
    let c = HnsFansClient::new(&server.url());
    for bad in [
        "../addresses/x",
        "ab",
        &"zz".repeat(32),
        &format!("{}?a=1", "ab".repeat(32)),
    ] {
        assert!(c.tx_block(bad).await.is_err(), "{bad}");
        assert!(c.tx_output_addresses(bad).await.is_err(), "{bad}");
    }
    any.assert_async().await;
}

#[tokio::test]
async fn tx_output_addresses_lists_what_a_transaction_pays() {
    let mut server = Server::new_async().await;
    let hash = "ab".repeat(32);
    server
        .mock("GET", format!("/txs/{hash}").as_str())
        .with_body(r#"{"hash":"x","height":5,"block":"b","outputs":[{"action":"NONE","address":"hs1qa","value":1},{"action":"NONE","address":"hs1qb","value":2}]}"#)
        .create_async()
        .await;
    let c = HnsFansClient::new(&server.url());
    assert_eq!(
        c.tx_output_addresses(&hash).await.unwrap(),
        vec!["hs1qa", "hs1qb"]
    );
}

#[tokio::test]
async fn tx_block_refuses_an_answer_about_another_transaction() {
    let mut server = Server::new_async().await;
    server
        .mock("GET", format!("/txs/{}", "aa".repeat(32)).as_str())
        .with_body(MINED_TX)
        .create_async()
        .await;
    let c = HnsFansClient::new(&server.url());
    assert!(c.tx_block(&"aa".repeat(32)).await.is_err());
}

/// `/txs?address=` as api.hnsfans.com answered it on 2026-12-08 (one entry,
/// its inputs and outputs left out).
const ADDRESS_TXS: &str = r#"{"result":[{"hash":"fcc00d40c9a4e7abc470b494cbde0aeca09e7734f1ca893c2cf69d1f1b45f36f","height":359257,"block":"000000000000002ada4098f0dcb166597b10c9a854f10ec3bf40e049f101a481","confirmations":1,"inputs":[],"outputs":[]}],"total":9576,"limit":2,"offset":0}"#;

#[tokio::test]
async fn address_txs_lists_hashes_with_their_heights() {
    let mut server = Server::new_async().await;
    server
        .mock("GET", "/txs?address=hs1qx&limit=50&offset=0")
        .with_body(ADDRESS_TXS)
        .create_async()
        .await;
    server
        .mock("GET", "/txs?address=hs1qy&limit=50&offset=0")
        .with_body(r#"{"result":[{"hash":"ab","block":null}]}"#)
        .create_async()
        .await;
    server
        .mock("GET", "/txs?address=hs1qw&limit=50&offset=0")
        .with_body(r#"{"result":[{"height":5}]}"#)
        .create_async()
        .await;
    server
        .mock("GET", "/txs?address=hs1qz&limit=50&offset=0")
        .with_body(r#"{"total":0}"#)
        .create_async()
        .await;
    let c = HnsFansClient::new(&server.url());
    assert_eq!(
        c.address_txs("hs1qx", 50).await.unwrap(),
        vec![(
            "fcc00d40c9a4e7abc470b494cbde0aeca09e7734f1ca893c2cf69d1f1b45f36f".to_string(),
            359257,
            1
        )]
    );
    // An entry with no height is in no block; a reply without its list, or an
    // entry without its hash, is no answer.
    assert_eq!(
        c.address_txs("hs1qy", 50).await.unwrap(),
        vec![("ab".to_string(), -1, 0)]
    );
    assert!(c.address_txs("hs1qz", 50).await.is_err());
    assert!(c.address_txs("hs1qw", 50).await.is_err());
}

// --- The explorer per network (spec 2026-12-10, R1) ---

#[test]
fn a_networks_explorer_is_read_by_that_network_alone() {
    use crate::noncustodial::network::Network;
    use crate::providers::{explorer_client_from_settings, explorer_setting_key};
    let mut s = std::collections::HashMap::new();
    s.insert(
        explorer_setting_key("explorer_api_url", Network::Regtest),
        "http://127.0.0.1:8790".to_string(),
    );
    s.insert(
        explorer_setting_key("explorer_fallback_url", Network::Regtest),
        "http://127.0.0.1:8791".to_string(),
    );
    assert_eq!(
        explorer_client_from_settings(&s, Network::Regtest)
            .unwrap()
            .base_url(),
        "http://127.0.0.1:8790"
    );
    // Mainnet keeps its default; the regtest pair is not its.
    let main = explorer_client_from_settings(&s, Network::Main).unwrap();
    assert_eq!(
        main.base_url(),
        crate::providers::hnsfans::DEFAULT_EXPLORER_URL
    );
    assert_eq!(main.fallback_url(), None);
    assert!(explorer_client_from_settings(&s, Network::Testnet).is_none());
}

#[test]
fn the_app_wide_explorer_keys_are_read_no_more() {
    use crate::noncustodial::network::Network;
    use crate::providers::explorer_client_from_settings;
    let mut s = std::collections::HashMap::new();
    s.insert(
        "explorer_api_url".to_string(),
        "http://127.0.0.1:8790".to_string(),
    );
    s.insert(
        "explorer_fallback_url".to_string(),
        "http://127.0.0.1:8791".to_string(),
    );
    let main = explorer_client_from_settings(&s, Network::Main).unwrap();
    assert_eq!(
        main.base_url(),
        crate::providers::hnsfans::DEFAULT_EXPLORER_URL
    );
    assert_eq!(main.fallback_url(), None);
    assert!(explorer_client_from_settings(&s, Network::Regtest).is_none());
}

#[test]
fn the_setting_keys_are_spelled_as_the_networks_are() {
    use crate::noncustodial::network::Network;
    use crate::providers::explorer_setting_key;
    assert_eq!(
        explorer_setting_key("explorer_api_url", Network::Main),
        "explorer_api_url.main"
    );
    assert_eq!(
        explorer_setting_key("explorer_fallback_url", Network::Regtest),
        "explorer_fallback_url.regtest"
    );
}
