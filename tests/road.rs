//! The road a call to the vision unit takes, and the road its gate call takes (`docs/api.md`,
//! 「Health」; `docs/engines.md`, 「The gate」): the unit's socket where one answers beside the port
//! of its address on this machine, the address itself everywhere else.

use std::sync::{Arc, Mutex};

use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use bmo_eye_client::{EyeClient, Health};
use eye_server::config::{Gate, Settings};
use eye_server::english::question;
use eye_server::tool::client_of_call;

/// A stand-in unit answering the health route on one road and naming that road by.
fn unit_road(said: &'static str) -> Router {
  Router::new().route(
    "/health",
    get(move || async move {
      Json(Health {
        ready: true,
        reason: None,
        version: said.to_owned(),
      })
    }),
  )
}

/// A stand-in gate reading every question on one road into a text that names that road.
fn gate_road(said: &'static str) -> Router {
  Router::new().route(
    "/translations",
    post(move || async move {
      Json(serde_json::json!({ "readings": [{ "text": format!("read over the {said}"), "whole": true }] }))
    }),
  )
}

/// A listener of its own on this machine's loopback, and where its address is called.
async fn loopback() -> (tokio::net::TcpListener, String) {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let base = format!("http://{}", listener.local_addr().unwrap());
  (listener, base)
}

/// Takes away the socket path where one stands, so nothing answers beside the port.
fn clear(base: &str) {
  if let Some(standing) = bmo_app_transport::path_for(base) {
    let _ = std::fs::remove_file(standing);
  }
}

/// The gate of the stand-in at `base`, with a token file of its own.
fn gate_at(base: &str) -> Gate {
  static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
  let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
  let dir = std::env::temp_dir().join(format!("bmo-eye-road-{}-{n}", std::process::id()));
  std::fs::create_dir_all(&dir).unwrap();
  let token = dir.join("gate.token");
  std::fs::write(&token, "gate-token").unwrap();

  Gate {
    address: Some(base.to_owned()),
    token_file: token.to_string_lossy().to_string(),
  }
}

/// A Korean question, its syllables counted out rather than written into the test.
fn korean(syllables: u32) -> String {
  (0..syllables).map(|at| char::from_u32(0xac00 + at * 29).unwrap()).collect()
}

async fn answered_by(base: &str) -> String {
  let plain = bmo_app_transport::client(base).expect("a client for the address");
  let answered: Health = plain
    .get(format!("{base}/health"))
    .send()
    .await
    .expect("the unit answered")
    .json()
    .await
    .expect("the answer reads");
  answered.version
}

async fn client_answered_by(base: &str) -> String {
  EyeClient::new(base).health().await.expect("the unit answered").version
}

#[tokio::test]
async fn a_call_to_the_unit_with_a_socket_beside_its_port_is_answered_on_that_socket() {
  let (listener, base) = loopback().await;
  // The road is answered by the listener, the path kept by its standing: the test serves on the
  // one and clears the other when its own assertions have run.
  let sockets = bmo_app_transport::beside(&listener);
  let (on_socket, standing) = sockets.into_iter().next().expect("the socket beside the port").into_parts();
  let over_address = tokio::spawn(async move { axum::serve(listener, unit_road("address")).await });
  let over_socket = tokio::spawn(async move { axum::serve(on_socket, unit_road("socket")).await });

  let said = answered_by(&base).await;
  let said_by_client = client_answered_by(&base).await;

  assert_eq!(said, "socket", "the call reached the unit by its socket");
  assert_eq!(said_by_client, "socket", "the published client takes the same road");
  over_address.abort();
  over_socket.abort();
  drop(standing);
}

#[tokio::test]
async fn a_call_to_the_unit_with_no_socket_beside_its_port_is_answered_on_its_address() {
  let (listener, base) = loopback().await;
  clear(&base);
  let over_address = tokio::spawn(async move { axum::serve(listener, unit_road("address")).await });

  let said = answered_by(&base).await;
  let said_by_client = client_answered_by(&base).await;

  assert_eq!(said, "address", "with no socket the address carries the call");
  assert_eq!(said_by_client, "address", "the published client keeps the address too");
  over_address.abort();
}

#[tokio::test]
async fn a_gate_call_with_a_socket_beside_its_port_travels_that_socket() {
  let (listener, base) = loopback().await;
  let sockets = bmo_app_transport::beside(&listener);
  let (on_socket, standing) = sockets.into_iter().next().expect("the socket beside the port").into_parts();
  let over_address = tokio::spawn(async move { axum::serve(listener, gate_road("address")).await });
  let over_socket = tokio::spawn(async move { axum::serve(on_socket, gate_road("socket")).await });

  let said = question(&gate_at(&base), None, &korean(4), 1).await;

  assert_eq!(said, "read over the socket\n\nAnswer in Korean.");
  over_address.abort();
  over_socket.abort();
  drop(standing);
}

#[tokio::test]
async fn a_gate_call_with_no_socket_beside_its_port_travels_its_address() {
  let (listener, base) = loopback().await;
  clear(&base);
  let over_address = tokio::spawn(async move { axum::serve(listener, gate_road("address")).await });

  let said = question(&gate_at(&base), None, &korean(4), 1).await;

  assert_eq!(said, "read over the address\n\nAnswer in Korean.");
  over_address.abort();
}

// The bearers one health call of the hosted tool's client sent a unit that answers the agency's key
// `key_status`.
async fn tool_bearers(key_status: StatusCode) -> Vec<String> {
  static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
  let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
  let root = std::env::temp_dir().join(format!("bmo-eye-tool-road-{}-{n}", std::process::id()));
  std::fs::create_dir_all(root.join("env/identity")).unwrap();
  std::fs::write(root.join("env/identity/agency.token"), "key-agency\n").unwrap();
  let asked: Arc<Mutex<Vec<String>>> = Arc::default();
  let kept = asked.clone();
  let route = get(move |headers: HeaderMap| {
    let bearer = headers["authorization"].to_str().unwrap().to_owned();
    kept.lock().unwrap().push(bearer.clone());
    let status = if bearer == "Bearer key-agency" { key_status } else { StatusCode::OK };
    async move { (status, Json(serde_json::json!({ "ready": true, "reason": null, "version": "v" }))) }
  });
  let (listener, base) = loopback().await;
  clear(&base);
  let serving =
    tokio::spawn(async move { axum::serve(listener, Router::new().route("/health", route)).await });
  let settings = Settings::parse(&format!(
    "listen = {listen:?}\nroot = {eye:?}\ntoken_file = \"unread\"\n[hosted.openrouter]\nenabled = false\n[hosted.gemini]\nenabled = false\n",
    listen = base.trim_start_matches("http://"),
    eye = root.join("eye").to_string_lossy(),
  ))
  .unwrap();

  let _ = client_of_call(&settings, "eye-token".to_owned()).health().await;

  serving.abort();
  let _ = std::fs::remove_dir_all(root);
  std::mem::take(&mut *asked.lock().unwrap())
}

#[tokio::test]
async fn the_hosted_tools_client_calls_under_the_agencys_key_and_once_more_only_where_it_is_refused() {
  let key = "Bearer key-agency";
  let token = "Bearer eye-token";

  assert_eq!(tool_bearers(StatusCode::OK).await, [key]);
  assert_eq!(tool_bearers(StatusCode::UNAUTHORIZED).await, [key, token]);
  assert_eq!(tool_bearers(StatusCode::FORBIDDEN).await, [key, token]);
  assert_eq!(tool_bearers(StatusCode::INTERNAL_SERVER_ERROR).await, [key]);
}
