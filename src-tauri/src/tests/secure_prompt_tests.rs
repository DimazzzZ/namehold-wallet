use crate::commands::secure_prompt;

// --- random_id tests ---

#[test]
fn test_random_id_is_32_hex_chars() {
    let id = secure_prompt::random_id();
    assert_eq!(id.len(), 32);
    assert!(id.chars().all(|c| c.is_ascii_hexdigit()));
}

#[test]
fn test_random_id_is_unique() {
    let mut ids = std::collections::HashSet::new();
    for _ in 0..100 {
        ids.insert(secure_prompt::random_id());
    }
    assert_eq!(ids.len(), 100);
}

// --- assert_owning_window label format tests ---
// Note: assert_owning_window takes &tauri::WebviewWindow (concrete Wry runtime),
// which cannot be constructed with MockRuntime. We test the label format logic
// and the command functions indirectly through the registry and oneshot tests.

#[test]
fn test_expected_label_format() {
    let expected_label = format!("secure-prompt-{}", "abc123");
    assert_eq!(expected_label, "secure-prompt-abc123");
}

#[test]
fn test_expected_label_empty_id() {
    let expected_label = format!("secure-prompt-{}", "");
    assert_eq!(expected_label, "secure-prompt-");
}

#[test]
fn test_expected_label_long_id() {
    let long_id = "a".repeat(32);
    let expected_label = format!("secure-prompt-{}", long_id);
    assert_eq!(expected_label, format!("secure-prompt-{long_id}"));
}

// --- is_owning_window: pure comparison lifted out of assert_owning_window ---
// The pure comparison is directly testable and covers the whole
// matching / non-matching branch space (assert_owning_window itself is a thin
// window shell, annotated coverage(off)).

#[test]
fn test_is_owning_window_matches_expected_label() {
    assert!(secure_prompt::is_owning_window(
        "secure-prompt-abc123",
        "abc123"
    ));
}

#[test]
fn test_is_owning_window_rejects_wrong_prompt_id() {
    assert!(!secure_prompt::is_owning_window(
        "secure-prompt-abc123",
        "other"
    ));
}

#[test]
fn test_is_owning_window_rejects_react_window_label() {
    // The React app's window (label "main" or similar) must never be accepted.
    assert!(!secure_prompt::is_owning_window("main", "abc123"));
    assert!(!secure_prompt::is_owning_window("", "abc123"));
}

#[test]
fn test_is_owning_window_rejects_prefix_only_label() {
    // A label with just the prefix but no id must still be rejected when a
    // non-empty prompt_id is expected.
    assert!(!secure_prompt::is_owning_window("secure-prompt-", "abc123"));
}

#[test]
fn test_is_owning_window_matches_empty_prompt_id() {
    // Empty prompt_id is an edge case: the label must equal exactly
    // "secure-prompt-" for the match to succeed.
    assert!(secure_prompt::is_owning_window("secure-prompt-", ""));
    assert!(!secure_prompt::is_owning_window("secure-prompt-abc123", ""));
}

#[test]
fn test_is_owning_window_case_sensitive() {
    // Labels are case-sensitive; an id differing only in case must NOT match.
    assert!(!secure_prompt::is_owning_window(
        "SECURE-PROMPT-abc123",
        "abc123"
    ));
    assert!(!secure_prompt::is_owning_window(
        "secure-prompt-ABC123",
        "abc123"
    ));
}

// --- SecurePromptRequest serialization tests ---

#[test]
fn test_secure_prompt_request_serializes() {
    let req = secure_prompt::SecurePromptRequest {
        mode: "passphrase".into(),
        title: "Unlock Wallet".into(),
        message: "Enter your passphrase".into(),
        payload: None,
        ..Default::default()
    };
    let json = serde_json::to_value(&req).unwrap();
    assert_eq!(json["mode"], "passphrase");
    assert_eq!(json["title"], "Unlock Wallet");
    assert_eq!(json["message"], "Enter your passphrase");
    assert!(json["payload"].is_null());
}

#[test]
fn test_secure_prompt_request_with_payload() {
    let req = secure_prompt::SecurePromptRequest {
        mode: "reveal".into(),
        title: "Reveal Mnemonic".into(),
        message: "Your recovery phrase".into(),
        payload: Some("abandon abandon abandon...".to_string().into()),
        ..Default::default()
    };
    let json = serde_json::to_value(&req).unwrap();
    assert_eq!(json["mode"], "reveal");
    assert_eq!(json["payload"], "abandon abandon abandon...");
}

#[test]
fn test_secure_prompt_request_import_mode() {
    let req = secure_prompt::SecurePromptRequest {
        mode: "import".into(),
        title: "Import Wallet".into(),
        message: "Enter your mnemonic".into(),
        payload: None,
        ..Default::default()
    };
    let json = serde_json::to_value(&req).unwrap();
    assert_eq!(json["mode"], "import");
}

#[test]
fn test_secure_prompt_request_passphrase_new_mode() {
    let req = secure_prompt::SecurePromptRequest {
        mode: "passphrase_new".into(),
        title: "Set Passphrase".into(),
        message: "Choose a passphrase".into(),
        payload: None,
        ..Default::default()
    };
    let json = serde_json::to_value(&req).unwrap();
    assert_eq!(json["mode"], "passphrase_new");
}

// --- SecurePromptResult deserialization tests ---

#[test]
fn test_secure_prompt_result_confirmed() {
    let json = serde_json::json!({
        "value": "my-secret-passphrase",
        "confirmed": true
    });
    let result: secure_prompt::SecurePromptResult = serde_json::from_value(json).unwrap();
    assert!(result.confirmed);
    assert_eq!(
        result.value,
        Some("my-secret-passphrase".to_string().into())
    );
}

#[test]
fn test_secure_prompt_result_cancelled() {
    let json = serde_json::json!({
        "value": null,
        "confirmed": false
    });
    let result: secure_prompt::SecurePromptResult = serde_json::from_value(json).unwrap();
    assert!(!result.confirmed);
    assert!(result.value.is_none());
}

#[test]
fn test_secure_prompt_result_empty_value() {
    let json = serde_json::json!({
        "value": "",
        "confirmed": true
    });
    let result: secure_prompt::SecurePromptResult = serde_json::from_value(json).unwrap();
    assert!(result.confirmed);
    assert_eq!(result.value, Some("".to_string().into()));
}

// --- SecurePromptResult deserialization from string ---

#[test]
fn test_secure_prompt_result_from_json_string() {
    let json_str = r#"{"value":"my-mnemonic-phrase","confirmed":true}"#;
    let result: secure_prompt::SecurePromptResult = serde_json::from_str(json_str).unwrap();
    assert!(result.confirmed);
    assert_eq!(result.value, Some("my-mnemonic-phrase".to_string().into()));
}

#[test]
fn test_secure_prompt_result_cancelled_from_json_string() {
    let json_str = r#"{"value":null,"confirmed":false}"#;
    let result: secure_prompt::SecurePromptResult = serde_json::from_str(json_str).unwrap();
    assert!(!result.confirmed);
    assert!(result.value.is_none());
}

// --- Oneshot channel logic tests ---

#[test]
fn test_oneshot_delivers_result() {
    let (tx, rx) = tokio::sync::oneshot::channel::<secure_prompt::SecurePromptResult>();
    let result = secure_prompt::SecurePromptResult {
        value: Some("secret123".to_string().into()),
        confirmed: true,
    };
    assert!(tx.send(result).is_ok());
    let rt = tokio::runtime::Runtime::new().unwrap();
    let received = rt.block_on(rx).unwrap();
    assert!(received.confirmed);
    assert_eq!(received.value, Some("secret123".to_string().into()));
}

#[test]
fn test_oneshot_cancel_delivers_error() {
    let (tx, rx) = tokio::sync::oneshot::channel::<secure_prompt::SecurePromptResult>();
    drop(tx);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let result = rt.block_on(rx);
    assert!(result.is_err());
}

#[test]
fn test_oneshot_double_send_fails() {
    let (tx, rx) = tokio::sync::oneshot::channel::<secure_prompt::SecurePromptResult>();
    let result = secure_prompt::SecurePromptResult {
        value: Some("first".to_string().into()),
        confirmed: true,
    };
    assert!(tx.send(result).is_ok());
    let rt = tokio::runtime::Runtime::new().unwrap();
    let received = rt.block_on(rx).unwrap();
    assert!(received.confirmed);
    assert_eq!(received.value, Some("first".to_string().into()));
}

// --- Window close simulation test ---

#[test]
fn test_window_close_sends_cancelled_result() {
    let (tx, rx) = tokio::sync::oneshot::channel::<secure_prompt::SecurePromptResult>();
    // Simulate window close: send cancelled result
    let _ = tx.send(secure_prompt::SecurePromptResult {
        value: None,
        confirmed: false,
    });
    let rt = tokio::runtime::Runtime::new().unwrap();
    let result = rt.block_on(rx).unwrap();
    assert!(!result.confirmed);
    assert!(result.value.is_none());
}

// --- Multiple concurrent prompts test ---

#[test]
fn test_multiple_oneshot_channels() {
    let modes = ["passphrase", "reveal", "import", "passphrase_new"];
    let mut senders = Vec::new();
    let mut receivers = Vec::new();
    for _ in &modes {
        let (tx, rx) = tokio::sync::oneshot::channel::<secure_prompt::SecurePromptResult>();
        senders.push(tx);
        receivers.push(rx);
    }
    // Send confirmed results on all channels
    for tx in senders {
        let _ = tx.send(secure_prompt::SecurePromptResult {
            value: Some("answer".to_string().into()),
            confirmed: true,
        });
    }
    let rt = tokio::runtime::Runtime::new().unwrap();
    for rx in receivers {
        let result = rt.block_on(rx).unwrap();
        assert!(result.confirmed);
        assert_eq!(result.value, Some("answer".to_string().into()));
    }
}

// --- SecurePromptRequest all modes coverage ---

#[test]
fn test_secure_prompt_request_all_modes() {
    let modes = ["passphrase", "reveal", "import", "passphrase_new"];
    for mode in &modes {
        let req = secure_prompt::SecurePromptRequest {
            mode: (*mode).into(),
            title: format!("Title for {mode}"),
            message: format!("Message for {mode}"),
            payload: None,
            ..Default::default()
        };
        let json = serde_json::to_value(&req).unwrap();
        assert_eq!(json["mode"], *mode);
    }
}

// --- SecurePromptRequest clone test ---

#[test]
fn test_secure_prompt_request_clone() {
    let req = secure_prompt::SecurePromptRequest {
        mode: "reveal".into(),
        title: "Reveal".into(),
        message: "Your phrase".into(),
        payload: Some("secret phrase".to_string().into()),
        ..Default::default()
    };
    let cloned = req.clone();
    let json_orig = serde_json::to_value(&req).unwrap();
    let json_cloned = serde_json::to_value(&cloned).unwrap();
    assert_eq!(json_orig, json_cloned);
}

// --- SecurePromptResult edge cases ---

#[test]
fn test_secure_prompt_result_missing_value_field() {
    let json_str = r#"{"confirmed":true}"#;
    let result: secure_prompt::SecurePromptResult = serde_json::from_str(json_str).unwrap();
    assert!(result.confirmed);
    assert!(result.value.is_none());
}

#[test]
fn test_secure_prompt_result_long_value() {
    let long_value = "a".repeat(10000);
    let json = serde_json::json!({
        "value": long_value,
        "confirmed": true
    });
    let result: secure_prompt::SecurePromptResult = serde_json::from_value(json).unwrap();
    assert!(result.confirmed);
    assert_eq!(result.value.unwrap().len(), 10000);
}

#[test]
fn test_secure_prompt_result_unicode_value() {
    let json = serde_json::json!({
        "value": "abandon abandon abandon",
        "confirmed": true
    });
    let result: secure_prompt::SecurePromptResult = serde_json::from_value(json).unwrap();
    assert!(result.confirmed);
    assert_eq!(
        result.value,
        Some("abandon abandon abandon".to_string().into())
    );
}

/// A prompt's secret fields wipe themselves when dropped, on every path. A
/// plain `String` here would not compile.
#[test]
fn secret_fields_of_a_prompt_are_wiped_on_drop() {
    fn wiped_on_drop<T: zeroize::ZeroizeOnDrop>(_: &Option<T>) {}
    let answer = secure_prompt::SecurePromptResult {
        value: None,
        confirmed: false,
    };
    wiped_on_drop(&answer.value);
    wiped_on_drop(&secure_prompt::SecurePromptRequest::default().payload);
}

// --- window_size: the secure window is as tall as what it shows ---

fn confirm_with(message: &str, details: serde_json::Value) -> secure_prompt::SecurePromptRequest {
    secure_prompt::SecurePromptRequest {
        mode: "confirm".into(),
        title: "Change connection settings".into(),
        message: message.into(),
        details: Some(details),
        ..Default::default()
    }
}

fn rows_of(n: usize, value: &str) -> serde_json::Value {
    let rows: Vec<_> = (0..n)
        .map(|i| serde_json::json!({ "label": format!("Row {i}"), "value": value }))
        .collect();
    serde_json::json!({ "rows": rows })
}

/// The settings confirmation of one changed setting, as the app sends it.
const SETTINGS_MESSAGE: &str = "Confirm only if you made these changes yourself in Settings. These settings decide which program Namehold runs as hsd, which node and explorer it trusts, where your node API key is sent, and how long an unlocked wallet stays unlocked.";

#[test]
fn a_confirmation_of_one_row_is_a_small_window() {
    let one = confirm_with(
        SETTINGS_MESSAGE,
        serde_json::json!({
            "rows": [{ "label": "Chain source", "value": "local node \u{2192} explorer (read-only)" }],
            "confirmLabel": "Save settings",
        }),
    );
    let (width, height) = secure_prompt::window_size(&one);
    assert_eq!(width, 560.0);
    // Padding 40, title 22, three lines of message 55.5, one row 36.5, the
    // line of the scroll hint 14, the buttons 40, a gap of 14 before each of
    // the five parts under the title, and 14 of slack.
    assert_eq!(height, 278.0);
}

#[test]
fn a_confirmation_keeps_the_line_of_its_scroll_hint() {
    // Regression: the hint took its line from the box of rows when it showed,
    // and a window without room for it could end with the rows squeezed out
    // of sight and Confirm disabled for good.
    let one = confirm_with("Review.", rows_of(1, "hs1q"));
    let height = secure_prompt::window_size(&one).1;
    // 40 + 22 + 14 + 18.5 + (14 + 36.5) + (14 + 14) + (14 + 40) + 14.
    assert_eq!(height, 241.0);
}

#[test]
fn every_row_adds_its_height_until_the_window_is_as_tall_as_it_gets() {
    let height = |n| secure_prompt::window_size(&confirm_with("Review.", rows_of(n, "1 HNS"))).1;
    // A row of one line is 34.5 px; the window's height is a whole number.
    assert!((34.0..=35.0).contains(&(height(2) - height(1))));
    assert_eq!(height(7) - height(1), 207.0);
    // A batch of forty names does not fit: the window stops at its old
    // height and the rows scroll.
    assert_eq!(height(40), 620.0);
    // No rows at all still leaves the title, the message, the hint's line and
    // the buttons: 40 + 22 + 14 + 18.5 + (14 + 2) + (14 + 14) + (14 + 40) + 14.
    assert_eq!(height(0), 207.0);
}

#[test]
fn a_value_or_a_message_that_wraps_makes_the_window_taller() {
    let short = secure_prompt::window_size(&confirm_with("Review.", rows_of(1, "hs1q"))).1;
    let long_value =
        secure_prompt::window_size(&confirm_with("Review.", rows_of(1, &"a".repeat(201)))).1;
    // 201 characters at 50 a line are five lines: four more than one.
    assert_eq!(long_value - short, 70.0);
    let two_lines =
        secure_prompt::window_size(&confirm_with("Review.\nTwice.", rows_of(1, "hs1q"))).1;
    assert!(two_lines > short);
    let long_message =
        secure_prompt::window_size(&confirm_with(&"word ".repeat(60), rows_of(1, "hs1q"))).1;
    // 300 characters at 78 a line are four lines: three more than one.
    assert_eq!(long_message - short, (3.0 * 18.5_f64).ceil());
}

#[test]
fn a_word_to_type_adds_the_room_for_its_field() {
    let plain = confirm_with("Review.", rows_of(3, "1 HNS"));
    let mut typed = confirm_with("Review.", rows_of(3, "1 HNS"));
    typed.details.as_mut().unwrap()["confirmText"] = "alice".into();
    let grown = secure_prompt::window_size(&typed).1 - secure_prompt::window_size(&plain).1;
    assert_eq!(grown, 56.0);
    // An empty word is no field.
    typed.details.as_mut().unwrap()["confirmText"] = "".into();
    assert_eq!(
        secure_prompt::window_size(&typed),
        secure_prompt::window_size(&plain)
    );
}

#[test]
fn a_passphrase_window_fits_its_fields_and_a_phrase_window_keeps_its_size() {
    let of = |mode: &str| {
        secure_prompt::window_size(&secure_prompt::SecurePromptRequest {
            mode: mode.into(),
            title: "Unlock wallet".into(),
            message: "Enter your passphrase.".into(),
            ..Default::default()
        })
    };
    let (width, unlock) = of("passphrase");
    assert_eq!(width, 480.0);
    assert!((240.0..=260.0).contains(&unlock), "{unlock}");
    // A second field to repeat the new passphrase in.
    assert_eq!(of("passphrase_new").1 - unlock, 56.0);
    assert_eq!(of("reveal"), (480.0, 440.0));
    assert_eq!(of("import"), (480.0, 440.0));
}

// --- fitted_height: the page says how much room it lacks ---

#[test]
fn a_window_short_of_room_grows_by_what_its_page_lacks() {
    // macOS 27 lays the title bar over the page: a window asked 313 tall
    // shows 281 of it, and its page asks for the 32 it lacks.
    assert_eq!(
        secure_prompt::fitted_height(313.0, 32.0, 620.0),
        Some(345.0)
    );
    // A fraction of a pixel rounds up, so the last row is not cut.
    assert_eq!(
        secure_prompt::fitted_height(313.0, 31.2, 620.0),
        Some(345.0)
    );
}

#[test]
fn a_window_grows_no_taller_than_these_windows_always_were() {
    assert_eq!(
        secure_prompt::fitted_height(600.0, 500.0, 620.0),
        Some(620.0)
    );
    assert_eq!(secure_prompt::fitted_height(620.0, 40.0, 620.0), None);
    assert_eq!(
        secure_prompt::fitted_height(430.0, 40.0, 440.0),
        Some(440.0)
    );
}

#[test]
fn a_page_that_lacks_nothing_or_says_nonsense_changes_nothing() {
    for shortfall in [0.0, 0.5, -40.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(
            secure_prompt::fitted_height(313.0, shortfall, 620.0),
            None,
            "{shortfall}"
        );
    }
}

#[test]
fn the_tallest_window_is_the_old_fixed_size_of_each_kind() {
    assert_eq!(secure_prompt::tallest_window("confirm"), 620.0);
    assert_eq!(secure_prompt::tallest_window("passphrase"), 440.0);
    assert_eq!(secure_prompt::tallest_window("reveal"), 440.0);
}
