//! The road a call to the vision unit takes, and the road its gate call takes (`docs/api.md`,
//! 「Health」; `docs/engines.md`, 「The gate」): the unit's socket where one answers beside the port
//! of its address on this machine, the address itself everywhere else.

use std::sync::{Arc, Mutex};

use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use bmo_eye_client::{EyeClient, Health};
use eye_server::config::Gate;
use eye_server::english::question;
use eye_server::tool::client_of_call;

use crate::support::{Scratch, korean, settings_at};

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

/// The gate of the stand-in at `base`, with a token file of its own in `dir`.
fn gate_at(base: &str, dir: &Scratch) -> Gate {
  let token = dir.join("gate.token");
  std::fs::write(&token, "gate-token").unwrap();

  Gate {
    address: Some(base.to_owned()),
    token_file: token.to_string_lossy().to_string(),
  }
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

  let said = client_answered_by(&base).await;

  assert_eq!(said, "socket", "the published client reached the unit by its socket");
  over_address.abort();
  over_socket.abort();
  drop(standing);
}

#[tokio::test]
async fn a_gate_call_with_a_socket_beside_its_port_travels_that_socket() {
  let (listener, base) = loopback().await;
  let sockets = bmo_app_transport::beside(&listener);
  let (on_socket, standing) = sockets.into_iter().next().expect("the socket beside the port").into_parts();
  let over_address = tokio::spawn(async move { axum::serve(listener, gate_road("address")).await });
  let over_socket = tokio::spawn(async move { axum::serve(on_socket, gate_road("socket")).await });

  let dir = Scratch::new("road");
  let said = question(&gate_at(&base, &dir), None, &korean(4), 1).await;

  assert_eq!(said, "read over the socket\n\nAnswer in Korean.");
  over_address.abort();
  over_socket.abort();
  drop(standing);
}

// The bearers one health call of the hosted tool's client sent a unit that answers the agency's key
// `key_status`.
async fn tool_bearers(key_status: StatusCode) -> Vec<String> {
  let root = Scratch::new("tool-road");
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
  let mut settings = settings_at(&root.join("eye"));
  settings.listen = base.trim_start_matches("http://").to_owned();

  let _ = client_of_call(&settings, "eye-token".to_owned()).health().await;

  serving.abort();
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
