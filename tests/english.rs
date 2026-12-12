//! What the gate is asked under (`docs/engines.md`, 「The gate」): the unit's key first, the gate's token once
//! where the key is refused, and no second ask after any other answer.

use std::sync::{Arc, Mutex};

use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use eye_server::config::Gate;
use eye_server::english::question;

/// The bearer of each call a stand-in was sent, none for a call with none.
type Bearers = Arc<Mutex<Vec<Option<String>>>>;

/// A gate answering the key `key_status` and every other bearer a reading.
async fn gate(key_status: StatusCode) -> (String, Bearers) {
  let asked: Bearers = Arc::default();
  let kept = asked.clone();
  let router = Router::new().route(
    "/translations",
    post(move |headers: HeaderMap| {
      let bearer = headers.get("authorization").and_then(|value| value.to_str().ok()).map(str::to_owned);
      kept.lock().unwrap().push(bearer.clone());
      async move {
        if bearer.as_deref() == Some("Bearer key-eye") && !key_status.is_success() {
          return key_status.into_response();
        }
        Json(serde_json::json!({ "readings": [{ "text": "read", "whole": true }] })).into_response()
      }
    }),
  );
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = format!("http://{}", listener.local_addr().unwrap());
  tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
  (address, asked)
}

// A question in Hangul, its syllables counted out rather than written into the test.
fn korean() -> String {
  (0..4).map(|at| char::from_u32(0xac00 + at * 29).unwrap()).collect()
}

// What the gate was sent for one question asked under `key`, with a token file or with none, and what the
// model is then asked.
async fn asked(key_status: StatusCode, token: bool) -> (Vec<Option<String>>, String) {
  static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
  let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
  let file = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
    .join(format!("eye-gate-token-{}-{n}", std::process::id()));
  if token {
    std::fs::write(&file, "gate-token\n").unwrap();
  }
  let (address, bearers) = gate(key_status).await;
  let gate = Gate {
    address: Some(address),
    token_file: file.to_string_lossy().into_owned(),
  };
  let said = question(&gate, Some("key-eye"), &korean(), 1).await;
  let _ = std::fs::remove_file(file);
  let bearers = bearers.lock().unwrap().clone();
  (bearers, said)
}

fn bearer(token: &str) -> Option<String> {
  Some(format!("Bearer {token}"))
}

#[tokio::test]
async fn the_gate_is_asked_under_the_key_and_once_more_under_its_token_only_where_the_key_is_refused() {
  let (taken, said) = asked(StatusCode::OK, true).await;
  assert_eq!((taken, said.as_str()), (vec![bearer("key-eye")], "read\n\nAnswer in Korean."));

  for refusal in [StatusCode::UNAUTHORIZED, StatusCode::FORBIDDEN] {
    let (tried, said) = asked(refusal, true).await;
    assert_eq!(tried, [bearer("key-eye"), bearer("gate-token")], "{refusal}");
    assert_eq!(said, "read\n\nAnswer in Korean.");
  }

  let (tried, said) = asked(StatusCode::INTERNAL_SERVER_ERROR, true).await;
  assert_eq!(tried, [bearer("key-eye")]);
  assert_eq!(said, format!("{}\n\nAnswer in Korean.", korean()), "the question goes as written");

  let (tried, _) = asked(StatusCode::FORBIDDEN, false).await;
  assert_eq!(tried, [bearer("key-eye"), None], "with no token the second ask carries no credential");
}
