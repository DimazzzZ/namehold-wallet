//! Rust-owned secure prompt surface.
//!
//! This module implements the "secret never touches React" rule. Whenever the
//! backend needs to ingest a secret (a passphrase to unlock/encrypt) or egress
//! one (display a freshly-generated or decrypted mnemonic), it does so through a
//! dedicated, Rust-controlled `secure.html` webview window — NOT the React app.
//!
//! Lifecycle of a single prompt:
//!   1. A backend flow calls [`prompt_secure`] with a [`SecurePromptRequest`].
//!   2. We register the request in [`AppState::secure_prompts`] keyed by a random
//!      id, open a `secure-prompt-<id>` window pointed at `secure.html`, and
//!      `await` a oneshot channel.
//!   3. The secure window calls [`secure_prompt_fetch`] to read its request, then
//!      [`secure_prompt_submit`] with the user's answer, which fulfils the oneshot.
//!   4. The originating flow receives the [`SecurePromptResult`] and the window is
//!      closed by the backend.
//!
//! The secret value (passphrase or mnemonic) only ever flows window <-> backend.
//! It is never the return value of a React-invoked command.
//!
//! Coverage here is low and stays low: `prompt_secure`, `secure_prompt_fetch`,
//! `secure_prompt_submit` and `assert_owning_window` open, manage and close
//! Tauri windows and await oneshot channels fulfilled by frontend IPC, which a
//! unit test cannot drive without a full desktop runtime. Only `random_id` and
//! the `push_test_answer` helper are reachable. The logic worth testing —
//! secret handling and passphrase validation — lives in the callers
//! (`commands::secure_wallet`) and is covered through the secure-window
//! integration flow. This module is the plumbing.

use std::collections::HashMap;
use std::sync::Mutex;

use rand::RngCore;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, Runtime, State, WebviewUrl, WebviewWindowBuilder};
use tokio::sync::oneshot;
use zeroize::Zeroizing;

use crate::error::AppError;
use crate::AppState;

/// What an `import` prompt asks the user to type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportInput {
    RecoveryPhrase,
    Xpub,
}

/// A request shown by the secure window. `payload` carries display-only secret
/// material (e.g. a mnemonic to reveal); it is sent window-ward only.
///
/// `payload` is wiped when the request (or a clone of it) is dropped. Known
/// limitation (documented, accepted): when it carries a mnemonic for a `reveal`
/// prompt, the value is serialised through `serde_json` and the Tauri IPC
/// bridge into the window's webview. Those copies, and the same ones of a
/// passphrase or phrase typed into a window, are outside the wallet's reach
/// and cannot be wiped; the window is closed by the backend once the user
/// answers. Any tightening here would require a shared-memory or zero-copy IPC
/// channel, which Tauri does not expose today.
#[derive(Clone, Default, Serialize)]
pub struct SecurePromptRequest {
    /// One of: `passphrase`, `passphrase_new`, `reveal`, `import`, `confirm`.
    pub mode: String,
    pub title: String,
    pub message: String,
    /// For `reveal`: the mnemonic to display. `None` otherwise.
    /// See the struct-level doc-comment for the IPC-transience caveat.
    pub payload: Option<Zeroizing<String>>,
    /// For `import`: what the user is asked to type, `recovery_phrase` or
    /// `xpub`; the window picks its placeholder and empty-entry error from it.
    /// `None` means a recovery phrase.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<ImportInput>,
    /// Structured details rendered by the window for read-only display.
    /// Used by `confirm` mode to show tx summary rows (label + value pairs).
    /// `None` for other modes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
}

/// The user's answer to a secure prompt. `value` is wiped when it is dropped,
/// on every path, whoever holds it by then.
#[derive(Clone, Deserialize)]
pub struct SecurePromptResult {
    /// Entered secret (passphrase for `passphrase*`, mnemonic for `import`).
    pub value: Option<Zeroizing<String>>,
    /// `true` when the user confirmed; `false` on cancel / window close.
    pub confirmed: bool,
}

/// A prompt awaiting an answer. The `responder` is taken exactly once.
pub struct PendingPrompt {
    request: SecurePromptRequest,
    responder: Option<oneshot::Sender<SecurePromptResult>>,
}

/// Registry of in-flight prompts, stored on [`AppState`].
#[allow(dead_code)]
pub type SecurePromptRegistry = Mutex<HashMap<String, PendingPrompt>>;

pub(crate) fn random_id() -> String {
    let mut bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

// Test-only queue of canned answers for `prompt_secure`. When non-empty, a
// call to `prompt_secure` pops the next answer instead of opening a real
// webview window (which the `mock_builder` runtime can't create). This lets
// integration tests drive the confirmation flow deterministically.
#[cfg(test)]
thread_local! {
    static TEST_ANSWERS: std::cell::RefCell<
        std::collections::VecDeque<Result<SecurePromptResult, AppError>>,
    > = const { std::cell::RefCell::new(std::collections::VecDeque::new()) };
}

/// Enqueue a canned answer that the next `prompt_secure` call will return.
#[cfg(test)]
pub(crate) fn push_test_answer(result: SecurePromptResult) {
    TEST_ANSWERS.with(|q| q.borrow_mut().push_back(Ok(result)));
}

/// Make the next `prompt_secure` call fail, as when the window cannot open.
#[cfg(test)]
pub(crate) fn push_test_prompt_failure() {
    TEST_ANSWERS.with(|q| {
        q.borrow_mut()
            .push_back(Err(AppError::Other("failed to open secure window".into())))
    });
}

/// Drop every queued answer no prompt took (a test that expected no
/// prompt), so it cannot answer a later prompt on this thread.
#[cfg(test)]
pub(crate) fn clear_test_answers() {
    TEST_ANSWERS.with(|q| q.borrow_mut().clear());
}

// Test-only action run once when the next queued answer is taken: a test
// changes the world "while the prompt is open".
#[cfg(test)]
thread_local! {
    static TEST_ON_ANSWER: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

/// Run `f` when `prompt_secure` next answers from the test queue, before it
/// returns that answer.
#[cfg(test)]
pub(crate) fn on_next_test_answer(f: impl FnOnce() + 'static) {
    TEST_ON_ANSWER.with(|h| *h.borrow_mut() = Some(Box::new(f)));
}

// Test-only record of every request `prompt_secure` answered from the
// queue, so a test can read the rows the window would have shown.
#[cfg(test)]
thread_local! {
    static TEST_REQUESTS: std::cell::RefCell<Vec<SecurePromptRequest>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Drain the requests `prompt_secure` answered from the test queue, oldest
/// first.
#[cfg(test)]
pub(crate) fn take_test_requests() -> Vec<SecurePromptRequest> {
    TEST_REQUESTS.with(|r| std::mem::take(&mut *r.borrow_mut()))
}

// The secure window's layout (`STYLE` in src/secure/render.ts), in logical
// pixels: what `window_size` adds up. The character widths are on the wide
// side, so a line that fits by this count fits on screen.
const WRAP_PADDING: f64 = 20.0;
const GAP: f64 = 14.0;
const TITLE_HEIGHT: f64 = 22.0;
const MESSAGE_LINE: f64 = 18.5;
const PROSE_CHAR: f64 = 6.6;
const INPUT_HEIGHT: f64 = 42.0;
const ERROR_LINE: f64 = 14.0;
const BUTTONS_HEIGHT: f64 = 40.0;
/// The line `Scroll to the end of the details to continue.` keeps, shown or
/// not (`.hint[hidden]` in STYLE).
const HINT_LINE: f64 = 14.0;
const ROW_PADDING: f64 = 17.0;
const ROW_LINE: f64 = 17.5;
const ROW_SIDES: f64 = 26.0;
const LABEL_CHAR: f64 = 7.0;
const VALUE_CHAR: f64 = 8.0;
/// Room past the sum, for a font that runs larger than these numbers.
const SLACK: f64 = 14.0;
const SHORTEST_WINDOW: f64 = 200.0;

/// Lines `text` takes at `per_line` characters a line: each line of its own
/// at least one.
fn wrapped_lines(text: &str, per_line: f64) -> f64 {
    let per_line = per_line.floor().max(1.0);
    text.split('\n')
        .map(|line| (line.chars().count() as f64 / per_line).ceil().max(1.0))
        .sum()
}

/// Height of the box of rows a confirmation shows, `body` wide.
fn details_height(body: f64, details: Option<&serde_json::Value>) -> f64 {
    let inner = body - ROW_SIDES;
    let rows = details
        .and_then(|d| d.get("rows"))
        .and_then(|r| r.as_array())
        .map(Vec::as_slice)
        .unwrap_or_default();
    let text = |row: &serde_json::Value, key: &str| -> String {
        row.get(key)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    };
    let rows: f64 = rows
        .iter()
        .map(|row| {
            let label = text(row, "label");
            let value = text(row, "value");
            // The label column: 80 px at least, 40 % of the row at most.
            let natural = label.chars().count() as f64 * LABEL_CHAR;
            let label_width = natural.clamp(80.0, inner * 0.4);
            let label_lines = wrapped_lines(&label, label_width / LABEL_CHAR);
            let value_width = inner - label_width - 10.0;
            let value_lines = wrapped_lines(&value, value_width / VALUE_CHAR);
            ROW_PADDING + label_lines.max(value_lines) * ROW_LINE
        })
        .sum();
    rows + 2.0
}

/// The inner size of the secure window for `request`: as tall as what it
/// shows, up to the height these windows always had. A confirmation lists
/// every row of what is signed (a batch names each name): it gets the room to
/// show them and scrolls past that, and one with a single row is a small
/// window, not a tall one with an empty box. The windows that show or take a
/// recovery phrase keep their full size.
pub(crate) fn window_size(request: &SecurePromptRequest) -> (f64, f64) {
    let width = if request.mode == "confirm" {
        560.0
    } else {
        480.0
    };
    let tallest = tallest_window(&request.mode);
    let body = width - 2.0 * WRAP_PADDING;
    // What stands under the title and the message, top to bottom.
    let parts: Vec<f64> = match request.mode.as_str() {
        "passphrase" => vec![INPUT_HEIGHT, ERROR_LINE, BUTTONS_HEIGHT],
        "passphrase_new" => vec![INPUT_HEIGHT, INPUT_HEIGHT, ERROR_LINE, BUTTONS_HEIGHT],
        "confirm" => {
            let details = request.details.as_ref();
            let mut parts = vec![details_height(body, details), HINT_LINE];
            // The word to type before the confirmation is taken.
            let typed = details
                .and_then(|d| d.get("confirmText"))
                .is_some_and(|t| t.as_str().is_some_and(|t| !t.is_empty()));
            if typed {
                parts.push(INPUT_HEIGHT);
            }
            parts.push(BUTTONS_HEIGHT);
            parts
        }
        _ => return (width, tallest),
    };
    let message = wrapped_lines(&request.message, body / PROSE_CHAR) * MESSAGE_LINE;
    let content = 2.0 * WRAP_PADDING
        + TITLE_HEIGHT
        + GAP
        + message
        + parts.iter().map(|part| GAP + part).sum::<f64>()
        + SLACK;
    (width, content.ceil().clamp(SHORTEST_WINDOW, tallest))
}

/// The height a secure window of `mode` never grows past: the fixed size
/// these windows had before they were sized to what they show.
pub(crate) fn tallest_window(mode: &str) -> f64 {
    if mode == "confirm" {
        620.0
    } else {
        440.0
    }
}

/// The height a secure window `current` tall grows to when its page says it
/// lacks `shortfall` (CSS px), or `None` to leave it: less than a pixel, a
/// number that is not one, or a window already at `tallest`. Never past
/// `tallest`: what still does not fit scrolls, as before.
pub(crate) fn fitted_height(current: f64, shortfall: f64, tallest: f64) -> Option<f64> {
    if !shortfall.is_finite() || shortfall < 1.0 || current >= tallest {
        return None;
    }
    Some((current + shortfall).ceil().min(tallest))
}

/// Open a secure window for `request` and block until the user answers (or
/// closes the window, which resolves to a non-confirmed result).
///
/// This MUST NOT be called while holding the `AppState::db` lock, since it
/// awaits user interaction.
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn prompt_secure<R: Runtime>(
    app: &AppHandle<R>,
    request: SecurePromptRequest,
) -> Result<SecurePromptResult, AppError> {
    // Test seam: if a canned answer is queued, return it without opening a
    // window. Compiled only into test builds.
    #[cfg(test)]
    {
        if let Some(answer) = TEST_ANSWERS.with(|q| q.borrow_mut().pop_front()) {
            let _ = app;
            TEST_REQUESTS.with(|r| r.borrow_mut().push(request));
            if let Some(f) = TEST_ON_ANSWER.with(|h| h.borrow_mut().take()) {
                f();
            }
            return answer;
        }
    }
    let id = random_id();
    let (width, height) = window_size(&request);
    let (tx, rx) = oneshot::channel();

    {
        let state = app
            .try_state::<AppState>()
            .ok_or_else(|| AppError::Other("app state unavailable".into()))?;
        let mut map = state
            .secure_prompts
            .lock()
            .map_err(|e| AppError::Lock(e.to_string()))?;
        map.insert(
            id.clone(),
            PendingPrompt {
                request,
                responder: Some(tx),
            },
        );
    }

    let label = format!("secure-prompt-{id}");
    let window = WebviewWindowBuilder::new(app, &label, WebviewUrl::App("secure.html".into()))
        .title("Namehold — Secure")
        .inner_size(width, height)
        .resizable(false)
        .focused(true)
        .always_on_top(true)
        .build()
        .map_err(|e| AppError::Other(format!("failed to open secure window: {e}")))?;

    // If the user closes the window before submitting, resolve as cancelled so
    // the awaiting flow does not hang forever.
    {
        let app = app.clone();
        let id = id.clone();
        window.on_window_event(move |event| {
            if matches!(event, tauri::WindowEvent::CloseRequested { .. }) {
                if let Some(state) = app.try_state::<AppState>() {
                    if let Ok(mut map) = state.secure_prompts.lock() {
                        if let Some(mut pending) = map.remove(&id) {
                            if let Some(resp) = pending.responder.take() {
                                let _ = resp.send(SecurePromptResult {
                                    value: None,
                                    confirmed: false,
                                });
                            }
                        }
                    }
                }
            }
        });
    }

    let result = rx
        .await
        .map_err(|_| AppError::Other("secure prompt was cancelled".into()))?;

    // Close the window and clean up the registry regardless of outcome.
    let _ = window.close();
    if let Some(state) = app.try_state::<AppState>() {
        if let Ok(mut map) = state.secure_prompts.lock() {
            map.remove(&id);
        }
    }

    Ok(result)
}

/// Reject any caller whose window is not the exact secure window that owns this
/// prompt. This bars the React window (and any other secure window) from reading
/// a `reveal` payload (the mnemonic) or answering on another window's behalf.
/// App commands are not ACL-gated in Tauri v2, so this in-command check is the
/// real enforcement boundary.
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn assert_owning_window(
    window: &tauri::WebviewWindow,
    prompt_id: &str,
) -> Result<(), AppError> {
    if !is_owning_window(window.label(), prompt_id) {
        return Err(AppError::Other("forbidden".into()));
    }
    Ok(())
}

/// Pure comparison extracted from [`assert_owning_window`] for testability.
/// Returns `true` when `label` matches the expected `secure-prompt-{prompt_id}` format.
pub(crate) fn is_owning_window(label: &str, prompt_id: &str) -> bool {
    label == format!("secure-prompt-{prompt_id}")
}

/// Served to the secure window only: returns the request it should render.
#[tauri::command]
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn secure_prompt_fetch(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    prompt_id: String,
) -> Result<SecurePromptRequest, AppError> {
    assert_owning_window(&window, &prompt_id)?;
    let map = state
        .secure_prompts
        .lock()
        .map_err(|e| AppError::Lock(e.to_string()))?;
    map.get(&prompt_id)
        .map(|p| p.request.clone())
        .ok_or_else(|| AppError::NotFound("secure prompt".into()))
}

/// Served to the secure window only: grows it by what its page lacks
/// ([`fitted_height`]). The size is an estimate ([`window_size`]), and a
/// system can take part of the window from the page (macOS 27 lays the title
/// bar over it), which would cut the rows of a confirmation.
#[tauri::command]
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn secure_prompt_fit(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    prompt_id: String,
    shortfall: f64,
) -> Result<(), AppError> {
    assert_owning_window(&window, &prompt_id)?;
    let mode = {
        let map = state
            .secure_prompts
            .lock()
            .map_err(|e| AppError::Lock(e.to_string()))?;
        map.get(&prompt_id)
            .map(|p| p.request.mode.clone())
            .ok_or_else(|| AppError::NotFound("secure prompt".into()))?
    };
    let scale = window
        .scale_factor()
        .map_err(|e| AppError::Other(format!("secure window: {e}")))?;
    let inner = window
        .inner_size()
        .map_err(|e| AppError::Other(format!("secure window: {e}")))?
        .to_logical::<f64>(scale);
    if let Some(height) = fitted_height(inner.height, shortfall, tallest_window(&mode)) {
        window
            .set_size(tauri::LogicalSize::new(inner.width, height))
            .map_err(|e| AppError::Other(format!("secure window: {e}")))?;
    }
    Ok(())
}

/// Served to the secure window only: delivers the user's answer.
#[tauri::command]
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn secure_prompt_submit(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    prompt_id: String,
    result: SecurePromptResult,
) -> Result<(), AppError> {
    assert_owning_window(&window, &prompt_id)?;
    let mut map = state
        .secure_prompts
        .lock()
        .map_err(|e| AppError::Lock(e.to_string()))?;
    let pending = map
        .get_mut(&prompt_id)
        .ok_or_else(|| AppError::NotFound("secure prompt".into()))?;
    let responder = pending
        .responder
        .take()
        .ok_or_else(|| AppError::Other("secure prompt already answered".into()))?;
    responder
        .send(result)
        .map_err(|_| AppError::Other("secure prompt receiver dropped".into()))?;
    Ok(())
}
