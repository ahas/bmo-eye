//! The routes `docs/api.md` states, answered against stand-in backends: a look walks its chain, records what
//! every rung did, and answers from the first that does.

use bmo_app_testing::Account as StandInAccount;
use std::sync::{Arc, Mutex};

use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use bmo_eye_client::*;
use eye_server::admission::{Account, designed};
use eye_server::routes::{App, app};
use eye_server::store::Store;
use serde_json::Value;

use crate::support::{Scratch, korean, new_look, serve, settings_at, silent, upload_look};

/// What a stand-in answers a chat with, made from the request it was sent.
type Reply = Arc<dyn Fn(&Value) -> Value + Send + Sync>;

/// The requests a stand-in was sent, in order.
type Received = Arc<Mutex<Vec<Value>>>;

/// The model the harness's vision service serves.
const VISION_MODEL: &str = "qwen4-35b-a3b-compact";

/// A stand-in for one chat backend, the vision service or OpenRouter: it answers every chat with what
/// `reply` makes of it, answers `/v1/models` with the model it serves, and keeps every request.
async fn stand_in(reply: Reply) -> (String, Received) {
  stand_in_serving(reply, &[VISION_MODEL]).await
}

/// A stand-in whose `/v1/models` lists exactly the model ids given.
async fn stand_in_serving(reply: Reply, models: &[&str]) -> (String, Received) {
  let received: Received = Arc::default();
  let kept = received.clone();
  let listed: Vec<Value> = models.iter().map(|id| serde_json::json!({"id": id})).collect();
  let chat = post(move |Json(body): Json<Value>| {
    let answer = reply(&body);
    kept.lock().unwrap().push(body);
    async move { Json(answer) }
  });
  let listed = Arc::new(listed);
  let models = {
    let listed = listed.clone();
    get(move || {
      let listed = listed.clone();
      async move { Json(serde_json::json!({"data": &*listed})) }
    })
  };
  let router = Router::new()
    .route("/v1/chat/completions", chat.clone())
    .route("/chat/completions", chat)
    .route("/v1/models", models);
  (serve(router).await, received)
}

/// A reply that counts the pictures it was sent, as the vision service's timing block reports them.
pub(crate) fn counting() -> Reply {
  Arc::new(|body| {
    let images = body["messages"][0]["content"]
      .as_array()
      .map(|c| c.iter().filter(|p| p["type"] == "image_url").count())
      .unwrap_or(0);
    serde_json::json!({
      "choices": [{"message": {"content": format!("answer: {images} pictures")}}],
      "timings": {"prompt_n": 7 + 300 * images, "predicted_n": 5, "prompt_ms": 120.0, "predicted_ms": 50.0}
    })
  })
}

/// A reply of one text, ended for the reason given.
fn chat(content: &str, finish_reason: &str) -> Reply {
  let answer = serde_json::json!({
    "choices": [{"message": {"content": content}, "finish_reason": finish_reason}],
  });
  Arc::new(move |_| answer.clone())
}

/// A service whose chain is the stand-in vision service where one is named, then a stand-in OpenRouter
/// where one is given.
pub(crate) struct Service {
  pub(crate) base: String,
  pub(crate) token: String,
  pub(crate) dir: std::path::PathBuf,
  openrouter: Option<Received>,
  /// Takes the service's folder away with it.
  _scratch: Scratch,
}

impl Service {
  pub(crate) fn client(&self) -> EyeClient {
    EyeClient::new(&self.base).with_token(&self.token)
  }
}

/// A service over one stand-in vision service answering `reply`, with what it is sent kept.
pub(crate) async fn service_vision(reply: Reply) -> (Service, Received) {
  let (address, received) = stand_in(reply).await;
  (service_on(Some(address), None, None).await, received)
}

/// A service over one stand-in vision service answering `reply`, with the ffmpeg program the look runs set
/// to the one named.
pub(crate) async fn service_running(reply: Reply, ffmpeg: &str) -> Service {
  let (address, _) = stand_in(reply).await;
  service_built(Some(address), None, None, Some(ffmpeg), None).await
}

/// A service whose vision service stands at an address nothing answers on, for as long as the socket is held.
async fn service_with_vision_nobody_answers() -> (Service, tokio::net::TcpSocket) {
  let (socket, address) = silent();
  (service_on(Some(address), None, None).await, socket)
}

/// A service with no backend set up at all: the settings name no vision service and no OpenRouter.
async fn service_without_backends() -> Service {
  service_built(None, None, None, None, None).await
}

/// A service over the vision service standing at `address` (`None` where the settings name
/// no `[vision]` section), so a test can stand one up itself and still share the rest of the harness.
async fn service_on(vision: Option<String>, openrouter: Option<Reply>, gate: Option<String>) -> Service {
  service_built(vision, openrouter, gate, None, None).await
}

/// A service over the settings as given: the vision service at `address`, a stand-in OpenRouter where one
/// is given, the gate at `gate`, the ffmpeg program the look runs set to the one named, and speech read through
/// the hub at `hub`, turned off where none is given.
async fn service_built(
  vision: Option<String>,
  openrouter: Option<Reply>,
  gate: Option<String>,
  ffmpeg: Option<&str>,
  hub: Option<String>,
) -> Service {
  // The service's folder stands beside an env folder naming a stand-in receiver, which is where a call reads it:
  // it answers every agent the folder the service stands in and a call naming none as the real one does.
  let base = Scratch::new("service");
  std::fs::create_dir_all(base.join("eye")).unwrap();
  std::fs::create_dir_all(base.join("env")).unwrap();
  let dir = base.join("eye");
  let folder = dir.to_string_lossy().to_string();
  let (receiver, _) = crate::ground::receiver_by(move |supervisor| match supervisor {
    Some(_) => (
      axum::http::StatusCode::OK,
      serde_json::json!({"subject": "user:1", "folders": [folder]}),
    ),
    None => crate::ground::no_agent(),
  })
  .await;
  std::fs::write(
    base.join("env/receiver.env"),
    format!("RECEIVER_ADDRESS={receiver}\nRECEIVER_TOKEN=receiver-token\n"),
  )
  .unwrap();
  let mut settings = settings_at(&dir);
  settings.media.work_dir = dir.join("work").to_string_lossy().to_string();
  if let Some(program) = ffmpeg {
    settings.media.ffmpeg = program.to_string();
  }
  if let Some(address) = vision {
    let key = dir.join("vision.key");
    std::fs::write(&key, "test-key").unwrap();
    settings.vision = Some(eye_server::config::Vision {
      address: format!("{address}/v1"),
      model: VISION_MODEL.into(),
      key_file: key.to_string_lossy().to_string(),
    });
  }
  settings.hosted.openrouter.enabled = openrouter.is_some();
  let openrouter = match openrouter {
    Some(reply) => {
      let (address, received) = stand_in(reply).await;
      let key = dir.join("openrouter.key");
      std::fs::write(&key, "test-key").unwrap();
      settings.hosted.openrouter.address = address;
      settings.hosted.openrouter.key_file = key.to_string_lossy().to_string();
      settings.hosted.openrouter.model = Some("qwen/qwen3.7-flash".into());
      Some(received)
    }
    None => None,
  };
  settings.speech.enabled = hub.is_some();
  if let Some(hub) = hub {
    let env = dir.join("hub.env");
    std::fs::write(&env, "JAKE_CONTROL_TOKEN=hub-token\n").unwrap();
    settings.speech.agent = "node".into();
    settings.speech.hub = hub;
    settings.speech.hub_env = env.to_string_lossy().to_string();
    // The console's upload: a program that carries nothing and ends well.
    settings.speech.bun = "/usr/bin/true".into();
  }
  if let Some(address) = gate {
    let token = dir.join("gate.token");
    std::fs::write(&token, "gate-token").unwrap();
    settings.gate.address = Some(address);
    settings.gate.token_file = token.to_string_lossy().to_string();
  }
  let store = Store::open(&dir).unwrap();
  let token = "test-token".to_string();
  let router = app(App {
    settings: Arc::new(settings),
    store,
    token: Arc::new(token.clone()),
    account: None,
  });
  Service {
    base: serve(router).await,
    token,
    dir,
    openrouter,
    _scratch: base,
  }
}

async fn service() -> Service {
  service_vision(counting()).await.0
}

/// One `see` look at one picture, with the options given, held until it ends.
async fn see(service: &Service, options: NewOptions) -> Look {
  held(service, Mode::See, "who is shown?", options).await
}

/// One `read` look at one picture, with the options given, held until it ends.
async fn read(service: &Service, options: NewOptions) -> Look {
  held(service, Mode::Read, "what is written?", options).await
}

async fn held(service: &Service, mode: Mode, question: &str, options: NewOptions) -> Look {
  let client = service.client();
  let upload = client.upload(png(), "image/png").await.unwrap();
  let look = NewLook {
    options,
    ..upload_look(mode, question, upload.id)
  };
  client.create(&look, 30_000).await.unwrap()
}

fn json_format() -> NewOptions {
  NewOptions {
    format: Some("json".into()),
    ..NewOptions::default()
  }
}

pub(crate) fn png() -> Vec<u8> {
  // A one-pixel PNG is enough: the stand-in counts pictures, it does not read them.
  const ONE: &[u8] = &[
    0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0x0d, b'I', b'H', b'D', b'R', 0, 0, 0, 1, 0,
    0, 0, 1, 8, 6, 0, 0, 0, 0x1f, 0x15, 0xc4, 0x89, 0, 0, 0, 0x0a, b'I', b'D', b'A', b'T', 0x78, 0x9c,
    0x63, 0, 0, 0, 2, 0, 1, 0xfd, 0x8a, 0xb4, 0x68, 0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xae, 0x42, 0x60,
    0x82,
  ];
  ONE.to_vec()
}

// The facets of the slot one of the test's units asks for, as its own file would.
const ASKED: (&str, [&str; 2]) = ("asking", ["common/looks:look", "common/looks:upload"]);

/// The stand-in account service, the asking unit holding what is opened to every asker of the facets it asks.
async fn account_service(keys: &[(&str, &str)]) -> StandInAccount {
  StandInAccount::stand_also(keys, |caller, opened| caller == ASKED.0 && ASKED.1.contains(&opened)).await
}

#[tokio::test]
async fn a_look_walks_its_chain_and_records_every_rung() {
  let service = service().await;
  let client = service.client();
  let upload = client.upload(png(), "image/png").await.unwrap();
  let look = client
    .create(&upload_look(Mode::See, "what is shown?", upload.id), 30_000)
    .await
    .unwrap();
  assert_eq!(look.state, "done", "{:?}", look.error);
  assert_eq!(look.backend.as_ref().unwrap().name, "vision");
  assert_eq!(look.chain[0].state, "answered");
  assert!(look.answer.unwrap().text.contains("1 pictures"));
  assert_eq!(look.usage.prompt_tokens, Some(307));
}

#[tokio::test]
async fn an_upload_is_taken_up_to_its_ceiling_and_refused_over_it() {
  let service = service().await;
  let client = service.client();
  let mut picture = png();
  picture.resize(3 * 1024 * 1024, 0);
  let upload = client.upload(picture, "image/png").await.unwrap();
  assert_eq!(upload.bytes, 3 * 1024 * 1024);
  let mut picture = png();
  picture.resize(21 * 1024 * 1024, 0);
  let err = client.upload(picture, "image/png").await.unwrap_err();
  assert!(err.starts_with("413 too-large"), "{err}");
}

#[tokio::test]
async fn a_look_without_a_token_is_refused() {
  let service = service().await;
  let client = EyeClient::new(&service.base);
  let err = client.health().await.unwrap_err();
  assert!(err.contains("401"), "{err}");
}

#[tokio::test]
async fn a_body_that_does_not_read_answers_bad_request_with_a_code_and_an_error() {
  let service = service().await;
  let Service { base, token, .. } = &service;
  let answer = reqwest::Client::new()
    .request(reqwest::Method::POST, format!("{base}/looks"))
    .header("content-type", "application/json")
    .bearer_auth(token)
    .body(r#"{"mode": "see", "question": "what is shown?", "sources": [{"kind": "upload"}]}"#)
    .send()
    .await
    .unwrap();
  assert_eq!(answer.status().as_u16(), 400, "{answer:?}");
  let why = serde_json::from_str::<Failure>(&answer.text().await.unwrap()).unwrap();
  assert_eq!(why.code, "bad-request", "{why:?}");
  assert!(why.error.contains("sources[0]"), "{why:?}");
  assert!(why.error.contains("upload"), "{why:?}");
  // An option the mode holds none of is refused by the route too.
  let body = r#"{"mode": "see", "question": "what is shown?", "sources": [{"kind": "upload", "uploadId": 1}], "options": {"fps": 2}}"#;
  refused(take_in(&service.base, &service.token, body).await, 400, "bad-request", "fps").await;
}

#[tokio::test]
async fn a_query_that_does_not_read_answers_bad_request_with_a_code_and_an_error() {
  let service = service().await;
  let Service { base, token, .. } = &service;
  let answer = reqwest::Client::new()
    .request(reqwest::Method::GET, format!("{base}/looks?limit=not-a-number"))
    .bearer_auth(token)
    .send()
    .await
    .unwrap();
  assert_eq!(answer.status().as_u16(), 400, "{answer:?}");
  let why = serde_json::from_str::<Failure>(&answer.text().await.unwrap()).unwrap();
  assert_eq!(why.code, "bad-request", "{why:?}");
  assert!(why.error.contains("limit"), "{why:?}");
}

/// A route's refusal, read the way the document says every failure stands: at the status given,
/// with the code given and an error that names the word the route was handed.
async fn refused(answer: reqwest::Response, status: u16, code: &str, word: &str) {
  assert_eq!(answer.status().as_u16(), status, "{answer:?}");
  let why = serde_json::from_str::<Failure>(&answer.text().await.unwrap()).unwrap();
  assert_eq!(why.code, code, "{why:?}");
  assert!(why.error.contains(word), "{why:?}");
}

#[tokio::test]
async fn an_id_that_is_not_a_number_answers_no_route() {
  let service = service().await;
  let http = reqwest::Client::new();
  for (method, path) in [
    (reqwest::Method::GET, "/looks/not-a-number"),
    (reqwest::Method::DELETE, "/looks/not-a-number"),
    (reqwest::Method::GET, "/uploads/not-a-number/content"),
    (reqwest::Method::DELETE, "/uploads/not-a-number"),
  ] {
    let answer = http
      .request(method, format!("{}{path}", service.base))
      .bearer_auth(&service.token)
      .send()
      .await
      .unwrap();
    refused(answer, 404, "no-route", "not-a-number").await;
  }
}

/// Upload bytes where each one names its position, so a span read back can be checked against it.
fn marked(count: usize) -> Vec<u8> {
  (0..count).map(|at| at as u8).collect()
}

/// One read of an upload's bytes under the `Range` header given.
async fn read_span(base: &str, token: &str, upload_id: i64, span: &str) -> reqwest::Response {
  reqwest::Client::new()
    .request(reqwest::Method::GET, format!("{base}/uploads/{upload_id}/content"))
    .bearer_auth(token)
    .header("range", span)
    .send()
    .await
    .unwrap()
}

/// An answer carries a header with the value given.
fn carries(answer: &reqwest::Response, name: &str, value: &str) -> bool {
  answer.headers().get(name).is_some_and(|held| held.as_bytes() == value.as_bytes())
}

#[tokio::test]
async fn a_range_header_answers_206_with_that_span() {
  let service = service().await;
  let Service { base, token, .. } = &service;
  let client = service.client();
  let whole = marked(300);
  let upload = client.upload(whole.clone(), "image/png").await.unwrap();
  let part = read_span(base, token, upload.id, "bytes=4-11").await;
  assert_eq!(part.status().as_u16(), 206, "{part:?}");
  assert!(carries(&part, "content-range", "bytes 4-11/300"), "{part:?}");
  assert!(carries(&part, "accept-ranges", "bytes"), "{part:?}");
  assert_eq!(part.bytes().await.unwrap().to_vec(), whole[4..12].to_vec());
  let rest = read_span(base, token, upload.id, "bytes=290-").await;
  assert_eq!(rest.status().as_u16(), 206, "{rest:?}");
  assert!(carries(&rest, "content-range", "bytes 290-299/300"), "{rest:?}");
  assert_eq!(rest.bytes().await.unwrap().to_vec(), whole[290..].to_vec());
  let past = read_span(base, token, upload.id, "bytes=1000-2000").await;
  assert_eq!(past.status().as_u16(), 200, "{past:?}");
  assert_eq!(past.bytes().await.unwrap().to_vec(), whole);
  let unread = read_span(base, token, upload.id, "not-a-range").await;
  assert_eq!(unread.status().as_u16(), 200, "{unread:?}");
  assert_eq!(unread.bytes().await.unwrap().to_vec(), whole);
}

#[tokio::test]
async fn a_look_with_more_sources_than_its_mode_takes_answers_too_large() {
  let service = service().await;
  let client = service.client();
  let one = client.upload(png(), "image/png").await.unwrap();
  let two = client.upload(png(), "image/png").await.unwrap();
  let pair = vec![SourceRef::Upload { upload_id: one.id }, SourceRef::Upload { upload_id: two.id }];
  let err = client.create(&new_look(Mode::Watch, "what is this?", pair), 0).await.unwrap_err();
  assert!(err.contains("413 too-large"), "{err}");
  assert!(err.contains("watch takes at most 1"), "{err}");
  let many = (0..17).map(|_| SourceRef::Upload { upload_id: one.id }).collect();
  let err = client.create(&new_look(Mode::See, "what is shown?", many), 0).await.unwrap_err();
  assert!(err.contains("413 too-large"), "{err}");
  assert!(err.contains("see takes at most 16"), "{err}");
}

#[tokio::test]
async fn a_question_over_its_ceiling_answers_bad_request() {
  let service = service().await;
  let client = service.client();
  let upload = client.upload(png(), "image/png").await.unwrap();
  let err = client
    .create(&upload_look(Mode::See, &"a".repeat(8001), upload.id), 0)
    .await
    .unwrap_err();
  assert!(err.contains("400 bad-request"), "{err}");
  assert!(err.contains("characters"), "{err}");
}

/// One `POST /looks` body with the whole body given, held by no wait.
async fn take_in(base: &str, token: &str, body: &str) -> reqwest::Response {
  reqwest::Client::new()
    .request(reqwest::Method::POST, format!("{base}/looks"))
    .header("content-type", "application/json")
    .bearer_auth(token)
    .body(body.to_string())
    .send()
    .await
    .unwrap()
}

#[test]
fn options_outside_a_modes_shape_are_refused_and_unset_ones_run_with_their_defaults() {
  for (mode, options, word) in [
    (Mode::See, r#"{"fps": 2}"#, "fps"),
    (Mode::Read, r#"{"speech": false}"#, "speech"),
    (Mode::See, r#"{"maxTokens": 4096}"#, "maxTokens"),
    (Mode::Watch, r#"{"maxTokens": 4096}"#, "maxTokens"),
    (Mode::Watch, r#"{"fps": 0.01}"#, "fps"),
    (Mode::Watch, r#"{"maxFrames": 1025}"#, "maxFrames"),
    (Mode::See, r#"{"format": "yaml"}"#, "format"),
    (Mode::See, r#"{"detail": "medium"}"#, "detail"),
    (Mode::Read, r#"{"pages": [0]}"#, "pages"),
    (Mode::Read, r#"{"language": "not a tag"}"#, "BCP"),
    (Mode::Read, r#"{"maxTokens": 0}"#, "maxTokens"),
    (Mode::Read, r#"{"maxTokens": 8193}"#, "maxTokens"),
    (Mode::See, r#"{"backend": "elsewhere"}"#, "backend is vision or openrouter"),
    (Mode::See, r#"{"model": ""}"#, "model is an OpenRouter model id"),
    (Mode::See, r#"{"model": "qwen/a model"}"#, "model is an OpenRouter model id"),
    (
      Mode::See,
      r#"{"backend": "vision", "model": "qwen/qwen3.7-flash"}"#,
      "set in the settings",
    ),
  ] {
    let asked: NewOptions = serde_json::from_str(options).unwrap();
    let why = asked.refusal_for(mode).unwrap_or_default();
    assert!(why.contains(word), "{mode:?} {options}: {why}");
  }
  // A name no mode holds does not read at all.
  let unknown = serde_json::from_str::<NewOptions>(r#"{"colour": "red"}"#).unwrap_err();
  assert!(unknown.to_string().contains("colour"), "{unknown}");

  let some = NewOptions {
    format: Some("markdown".into()),
    ..NewOptions::default()
  };
  assert_eq!(some.refusal_for(Mode::See), None);
  let filled = some.filled();
  assert_eq!(filled.format, "markdown");
  assert_eq!(filled.detail.as_deref(), Some("high"));
  assert_eq!(filled.fps, 1.0);
  assert_eq!(filled.max_frames, 12);
  assert_eq!(filled.language, "ko");
  assert_eq!(filled.max_tokens, 4096, "a read's answer has room for a dense page by default");
  assert!(filled.speech && filled.tables && !filled.hand_off);
}

#[tokio::test]
async fn a_mode_refuses_what_it_does_not_read() {
  let service = service().await;
  let Service { dir, .. } = &service;
  let client = service.client();
  let upload = client.upload(png(), "image/png").await.unwrap();
  let path = dir.join("not-a-video.txt");
  std::fs::write(&path, "text").unwrap();
  let err = client
    .create(
      &NewLook {
        agent: Some("agent-a".into()),
        ..new_look(
          Mode::Watch,
          "what is this?",
          vec![SourceRef::Path {
            path: path.to_string_lossy().to_string(),
          }],
        )
      },
      0,
    )
    .await
    .unwrap_err();
  assert!(err.contains("unsupported-source"), "{err}");
  assert!(client.look(upload.id).await.is_err());
}

/// The modes of a service over the vision service at `address`, and the vision rung of its `see` chain.
async fn modes_over(address: String) -> (Vec<ModeInfo>, ChainRung) {
  let service = service_on(Some(address), None, None).await;
  let modes = service.client().modes().await.unwrap();
  let see = modes.iter().find(|m| m.mode == "see").unwrap();
  let rung = see.chain[0].clone();
  (modes, rung)
}

#[tokio::test]
async fn the_modes_answer_each_chain_with_the_vision_service_s_state() {
  let (modes, rung) = modes_over(stand_in(counting()).await.0).await;
  assert_eq!(modes.len(), 3);
  let see = modes.iter().find(|m| m.mode == "see").unwrap();
  assert_eq!(see.chain.last().unwrap().name, "caller");
  assert_eq!(rung.name, "vision");
  assert_eq!(rung.state, "ready", "{rung:?}");
  assert!(rung.reason.is_none(), "{rung:?}");

  let (_, rung) = modes_over(stand_in_serving(counting(), &["another-model"]).await.0).await;
  assert_eq!(rung.state, "down", "{rung:?}");
  assert_eq!(rung.reason.as_deref(), Some("the vision service serves no model qwen4-35b-a3b-compact"));

  let (_socket, address) = silent();
  let (_, rung) = modes_over(address).await;
  assert_eq!(rung.state, "down", "{rung:?}");
}

/// The store's upload folder made unreadable, so the store cannot be read again.
#[cfg(unix)]
fn close_store(dir: &std::path::Path) {
  use std::os::unix::fs::PermissionsExt as _;
  std::fs::set_permissions(dir.join("uploads"), std::fs::Permissions::from_mode(0o000)).unwrap();
}

/// Puts the store's upload folder back, so the test can let its own folder go.
#[cfg(unix)]
fn open_store(dir: &std::path::Path) {
  use std::os::unix::fs::PermissionsExt as _;
  std::fs::set_permissions(dir.join("uploads"), std::fs::Permissions::from_mode(0o700)).unwrap();
}

#[tokio::test]
async fn a_service_stands_ready_over_a_vision_service_and_with_no_backend_set_up_at_all() {
  for service in [service().await, service_without_backends().await] {
    let health = service.client().health().await.unwrap();
    assert!(health.ready, "{health:?}");
    assert!(health.reason.is_none(), "{health:?}");
    assert_eq!(health.version, eye_server::VERSION, "{health:?}");
  }
}

#[tokio::test]
async fn a_service_whose_backends_cannot_be_reached_answers_not_ready_and_still_takes_the_look() {
  let (service, _socket) = service_with_vision_nobody_answers().await;
  let client = EyeClient::new(&service.base).with_token(&service.token);
  let health = client.health().await.unwrap();
  assert!(!health.ready, "{health:?}");
  assert!(
    health
      .reason
      .as_deref()
      .unwrap_or_default()
      .contains("no backend of any chain could be reached"),
    "{health:?}",
  );
  let upload = client.upload(png(), "image/png").await.unwrap();
  let look = client.create(&upload_look(Mode::See, "what is shown?", upload.id), 0).await.unwrap();
  assert!(look.id > 0, "the look stands in the service: {look:?}");
}

#[tokio::test]
async fn a_store_that_cannot_be_read_refuses_a_look_with_the_wait() {
  let service = service().await;
  let Service {
    base, token, dir, ..
  } = &service;
  close_store(dir);
  let client = service.client();
  let health = client.health().await.unwrap();
  assert!(!health.ready, "{health:?}");
  assert!(
    health.reason.as_deref().unwrap_or_default().contains("upload folder"),
    "the store's own sentence says where it cannot be read: {health:?}",
  );
  let answer = reqwest::Client::new()
    .request(reqwest::Method::POST, format!("{base}/looks"))
    .bearer_auth(token)
    .header("content-type", "application/json")
    .body(
      r#"{"mode": "see", "question": "what is shown?", "sources": [{"kind": "upload", "uploadId": 1}]}"#,
    )
    .send()
    .await
    .unwrap();
  assert!(carries(&answer, "retry-after", "5"), "{answer:?}");
  refused(answer, 503, "not-ready", "upload folder").await;
  open_store(dir);
}

#[tokio::test]
async fn an_answer_cut_before_its_json_document_fails_its_rung_and_the_next_answers() {
  let (address, _) = stand_in(chat("```json\n", "length")).await;
  let service = service_on(Some(address), Some(chat("```json\n{\"people\": []}\n```", "stop")), None).await;
  let look = see(&service, json_format()).await;
  assert_eq!(look.state, "done", "{:?}", look.error);
  assert_eq!(look.chain[0].state, "failed");
  assert_eq!(look.chain[0].reason.as_deref(), Some("the answer holds no JSON document"));
  let answer = look.answer.unwrap();
  assert_eq!(answer.text, "{\"people\": []}");
  assert_eq!(answer.format, "json");
  assert!(!answer.truncated);
}

#[tokio::test]
async fn an_answer_cut_with_words_is_kept_and_marked_at_its_cap() {
  let (service, _) = service_vision(chat("half a receipt", "length")).await;
  let look = see(&service, NewOptions::default()).await;
  assert_eq!(look.state, "done", "{:?}", look.error);
  let answer = look.answer.unwrap();
  assert_eq!(answer.text, "half a receipt");
  assert!(answer.truncated);
  assert_eq!(look.chain[0].state, "answered", "the cut answer ends the chain at its own rung");
  assert_eq!(
    look.chain[0].reason.as_deref(),
    Some("the answer was cut at the 600-token cap; the text it wrote is kept")
  );
}

#[tokio::test]
async fn a_json_answer_cut_where_it_still_reads_is_kept() {
  let (service, _) = service_vision(chat("[{\"people\": []}]", "length")).await;
  let look = see(&service, json_format()).await;
  assert_eq!(look.state, "done", "{:?}", look.error);
  let answer = look.answer.unwrap();
  assert_eq!(answer.text, "[{\"people\": []}]");
  assert!(answer.truncated);
  assert_eq!(look.chain[0].state, "answered");
}

#[tokio::test]
async fn an_answer_cut_with_no_words_fails_its_rung() {
  let (service, _) = service_vision(chat("", "length")).await;
  let look = see(&service, NewOptions::default()).await;
  assert_eq!(look.state, "failed");
  assert_eq!(look.chain[0].state, "failed");
  assert_eq!(look.chain[0].reason.as_deref(), Some("the answer was cut at the 600-token cap"));
  assert!(look.answer.is_none());
}

#[tokio::test]
async fn a_read_look_asks_the_vision_service_for_the_default_cap_or_the_one_it_was_given() {
  for (options, expected) in [
    (NewOptions::default(), 4096),
    (
      NewOptions {
        max_tokens: Some(2000),
        ..NewOptions::default()
      },
      2000,
    ),
  ] {
    let (address, received) = stand_in(chat("the page's text", "stop")).await;
    let service = service_on(Some(address), None, None).await;
    let look = read(&service, options).await;
    assert_eq!(look.state, "done", "{:?}", look.error);
    assert_eq!(look.options.max_tokens, expected);
    let asked = received.lock().unwrap();
    assert_eq!(asked[0]["max_tokens"], serde_json::json!(expected));
  }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_of_a_broken_pdf_fails_and_leaves_no_work_behind() {
  let service = service().await;
  let client = service.client();
  let upload = client.upload(b"not a pdf".to_vec(), "application/pdf").await.unwrap();
  let look = client
    .create(&upload_look(Mode::Read, "what is written?", upload.id), 30_000)
    .await
    .unwrap();

  assert_eq!(look.state, "failed", "{look:?}");
  assert!(look.error.as_deref().unwrap_or_default().contains("pdftoppm"), "{look:?}");
  let left: Vec<_> = std::fs::read_dir(service.dir.join("work")).unwrap().flatten().collect();
  assert!(left.is_empty(), "{left:?}");
}

#[tokio::test]
async fn a_multi_page_read_keeps_a_page_cut_at_its_cap() {
  // The first page is cut at its cap with words written; the second answers whole.
  let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
  let kept = calls.clone();
  let reply: Reply = Arc::new(move |_| {
    if kept.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
      serde_json::json!({
        "choices": [{"message": {"content": "page one, cut"}, "finish_reason": "length"}],
        "timings": {"predicted_n": 2000},
      })
    } else {
      serde_json::json!({
        "choices": [{"message": {"content": "page two"}, "finish_reason": "stop"}],
        "timings": {"predicted_n": 4},
      })
    }
  });
  let (address, _) = stand_in(reply).await;
  let service = service_on(Some(address), None, None).await;
  let client = EyeClient::new(&service.base).with_token(&service.token);
  let first = client.upload(png(), "image/png").await.unwrap();
  let second = client.upload(png(), "image/png").await.unwrap();
  let look = client
    .create(
      &NewLook {
        options: NewOptions {
          max_tokens: Some(2000),
          ..NewOptions::default()
        },
        ..new_look(
          Mode::Read,
          "what is written?",
          vec![
            SourceRef::Upload {
              upload_id: first.id,
            },
            SourceRef::Upload {
              upload_id: second.id,
            },
          ],
        )
      },
      30_000,
    )
    .await
    .unwrap();
  assert_eq!(look.state, "done", "{:?}", look.error);
  let pages = look.pages.unwrap();
  assert_eq!(pages.len(), 2);
  assert_eq!(pages[0].page, 1);
  assert_eq!(pages[0].text, "page one, cut");
  assert!(pages[0].truncated, "a cut page keeps the text it wrote");
  assert_eq!(pages[1].page, 2);
  assert_eq!(pages[1].text, "page two");
  assert!(!pages[1].truncated);
}

#[tokio::test]
async fn a_look_that_did_not_ask_for_the_hand_off_fails_with_every_rung_s_reason() {
  let (service, _) = service_vision(chat("", "stop")).await;
  let look = see(&service, NewOptions::default()).await;
  assert_eq!(look.state, "failed");
  assert_eq!(
    look.error.as_deref(),
    Some(
      "every backend of the chain failed: vision failed: the engine answered no words; caller skipped: the \
       look did not ask for the caller's hand-off"
    )
  );
  assert!(look.answer.is_none());
}

/// A service over one stand-in vision service answering `vision_says` and a stand-in OpenRouter, with what
/// the vision service is sent kept.
async fn vision_and_openrouter(vision_says: Reply) -> (Service, Received) {
  let (address, received) = stand_in(vision_says).await;
  (service_on(Some(address), Some(chat("from openrouter", "stop")), None).await, received)
}

fn asked_of_openrouter(service: &Service) -> Vec<Value> {
  service.openrouter.as_ref().unwrap().lock().unwrap().clone()
}

/// A chain report as each rung's backend and state, in its order.
fn rungs(look: &Look) -> Vec<(&str, &str)> {
  look.chain.iter().map(|entry| (entry.backend.as_str(), entry.state.as_str())).collect()
}

fn on_backend(word: &str) -> NewOptions {
  NewOptions {
    backend: Some(word.into()),
    ..NewOptions::default()
  }
}

#[tokio::test]
async fn a_look_naming_no_backend_walks_the_settings_order() {
  let (service, vision) = vision_and_openrouter(chat("", "stop")).await;
  let look = see(&service, NewOptions::default()).await;
  assert_eq!(rungs(&look), [("vision", "failed"), ("openrouter", "answered")]);
  assert_eq!(vision.lock().unwrap().len(), 1);
  assert_eq!(asked_of_openrouter(&service)[0]["model"], "qwen/qwen3.7-flash");
  assert_eq!(asked_of_openrouter(&service)[0]["reasoning"], serde_json::json!({"enabled": false}));
}

#[tokio::test]
async fn a_look_naming_openrouter_asks_no_vision_service() {
  let (service, vision) = vision_and_openrouter(counting()).await;
  let look = see(&service, on_backend("openrouter")).await;
  assert_eq!(look.state, "done", "{:?}", look.error);
  assert_eq!(rungs(&look), [("openrouter", "answered")]);
  assert_eq!(look.options.backend.as_deref(), Some("openrouter"));
  assert!(vision.lock().unwrap().is_empty());
  assert_eq!(asked_of_openrouter(&service)[0]["model"], "qwen/qwen3.7-flash");
}

#[tokio::test]
async fn a_look_naming_a_model_alone_asks_openrouter_for_it() {
  let (service, vision) = vision_and_openrouter(counting()).await;
  let options = NewOptions {
    model: Some("qwen/qwen4-35b-a3b".into()),
    ..NewOptions::default()
  };
  let look = see(&service, options).await;
  assert_eq!(look.state, "done", "{:?}", look.error);
  assert!(vision.lock().unwrap().is_empty());
  assert_eq!(asked_of_openrouter(&service)[0]["model"], "qwen/qwen4-35b-a3b");
  assert_eq!(look.backend.as_ref().unwrap().model.as_deref(), Some("qwen/qwen4-35b-a3b"));
  assert_eq!(look.chain[0].model.as_deref(), Some("qwen/qwen4-35b-a3b"));
}

#[tokio::test]
async fn a_look_naming_vision_does_not_fall_through_to_openrouter() {
  let (service, vision) = vision_and_openrouter(chat("", "stop")).await;
  let look = see(&service, on_backend("vision")).await;
  assert_eq!(look.state, "failed");
  assert_eq!(rungs(&look), [("vision", "failed"), ("caller", "skipped")]);
  assert_eq!(vision.lock().unwrap().len(), 1);
  assert!(asked_of_openrouter(&service).is_empty());
}

#[tokio::test]
async fn a_look_naming_a_backend_the_settings_do_not_offer_says_why_it_was_skipped() {
  let (address, vision) = stand_in(counting()).await;
  let off = service_on(Some(address), None, None).await;
  let look = see(&off, on_backend("openrouter")).await;
  assert_eq!(look.state, "failed");
  assert_eq!(rungs(&look), [("openrouter", "skipped"), ("caller", "skipped")]);
  assert_eq!(
    look.chain[0].reason.as_deref(),
    Some("OpenRouter is switched off in the settings (hosted.openrouter.enabled)")
  );
  assert!(vision.lock().unwrap().is_empty());

  let no_vision = service_on(None, Some(chat("from openrouter", "stop")), None).await;
  let look = see(&no_vision, on_backend("vision")).await;
  assert_eq!(look.state, "failed");
  assert_eq!(rungs(&look), [("vision", "skipped"), ("caller", "skipped")]);
  assert_eq!(look.chain[0].reason.as_deref(), Some("no vision service is named in the settings"));
  assert!(asked_of_openrouter(&no_vision).is_empty());
}

#[tokio::test]
async fn a_multi_page_read_asks_the_named_model_for_every_page() {
  let (service, vision) = vision_and_openrouter(counting()).await;
  let client = EyeClient::new(&service.base).with_token(&service.token);
  let first = client.upload(png(), "image/png").await.unwrap();
  let second = client.upload(png(), "image/png").await.unwrap();
  let look = client
    .create(
      &NewLook {
        options: NewOptions {
          model: Some("qwen/qwen4-35b-a3b".into()),
          ..NewOptions::default()
        },
        ..new_look(
          Mode::Read,
          "what is written?",
          vec![
            SourceRef::Upload {
              upload_id: first.id,
            },
            SourceRef::Upload {
              upload_id: second.id,
            },
          ],
        )
      },
      30_000,
    )
    .await
    .unwrap();
  assert_eq!(look.state, "done", "{:?}", look.error);
  assert_eq!(look.pages.unwrap().len(), 2);
  assert!(vision.lock().unwrap().is_empty());
  let asked = asked_of_openrouter(&service);
  assert_eq!(asked.len(), 2);
  assert!(asked.iter().all(|body| body["model"] == "qwen/qwen4-35b-a3b"), "{asked:?}");
}

/// One call of the tool host's to `eye/see` at a picture on disk, under a session record whose labels are `labels`.
async fn tool_see(service: &Service, labels: Value) -> (Value, String) {
  tool_see_asking(service, serde_json::json!({}), labels).await
}

/// `tool_see` with the arguments of `more` named beside the path and the question.
async fn tool_see_asking(service: &Service, more: Value, labels: Value) -> (Value, String) {
  let path = picture(service);
  let mut arguments = serde_json::json!({"path": path, "question": "who is shown?"});
  arguments.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
  (tool_call(service, "eye/see", arguments, labels).await, path)
}

/// The path of a picture written into the service's folder.
fn picture(service: &Service) -> String {
  let picture = service.dir.join("picture.png");
  std::fs::write(&picture, png()).unwrap();
  std::fs::canonicalize(&picture).unwrap().to_string_lossy().to_string()
}

/// One call of the tool host's to `entry` with `arguments`, under a session record whose labels are `labels`.
async fn tool_call(service: &Service, entry: &str, arguments: Value, labels: Value) -> Value {
  let call = serde_json::json!({
    "protocol": 1,
    "kind": "call",
    "entry": entry,
    "arguments": arguments,
    "session": {"holderName": "tester", "labels": labels, "variables": {"BMO_RUN_AGENT": "tester-agent"}},
  });
  let client = EyeClient::new(&service.base).with_token(&service.token);
  // The source stands in the service's own folder, which is the ground the call is judged by: no hand keeps
  // the machine whole, and the ground here is the one folder the call's source stands in.
  let ground = eye_server::ground::Ground::own(vec![service.dir.clone()]);
  eye_server::tool::answer(&call, &client, Some(&ground)).await
}

#[tokio::test(flavor = "multi_thread")]
async fn every_tool_answer_is_one_the_output_schema_accepts() {
  let kept: Value = serde_json::from_str(include_str!("../look.json")).unwrap();
  let schema = jsonschema::validator_for(&kept).unwrap();
  let answering = service_running(counting(), "/usr/bin/ffmpeg").await;
  let (handing, _) = service_vision(chat("", "stop")).await;
  let clip = answering.dir.join("clip.mp4");
  crate::ground::make_clip(&clip);
  let clip = std::fs::canonicalize(&clip).unwrap().to_string_lossy().to_string();
  let shell = serde_json::json!({"line": "shell"});
  let chat_line = serde_json::json!({"line": "chat", "reads": ["image", "pdf"]});
  let question = "who is shown?";

  let answers = [
    ("see", "vision", tool_see(&answering, shell.clone()).await.0),
    ("see", "caller", tool_see(&handing, chat_line).await.0),
    (
      "read",
      "vision",
      tool_call(&answering, "eye/read", serde_json::json!({"path": picture(&answering)}), shell.clone())
        .await,
    ),
    (
      "watch",
      "vision",
      tool_call(&answering, "eye/watch", serde_json::json!({"path": clip, "question": question}), shell)
        .await,
    ),
  ];

  for (mode, backend, answer) in answers {
    assert_eq!(answer["isError"], false, "{answer}");
    let look = &answer["structuredContent"];
    assert_eq!(look["mode"], mode, "{answer}");
    assert_eq!(look["backend"]["name"], backend, "{answer}");
    assert_eq!(look["subject"], "user:1", "{answer}");
    let refused: Vec<String> = schema
      .iter_errors(look)
      .map(|error| format!("{}: {error}", error.instance_path()))
      .collect();
    assert!(refused.is_empty(), "eye/{mode} by {backend}: {refused:?}");
  }
}

#[tokio::test]
async fn a_tool_call_naming_a_backend_and_a_model_asks_openrouter_for_it() {
  let (service, vision) = vision_and_openrouter(counting()).await;
  let more = serde_json::json!({"backend": "openrouter", "model": "qwen/qwen4-35b-a3b"});
  let (answer, _) = tool_see_asking(&service, more, serde_json::json!({"line": "shell"})).await;
  assert_eq!(answer["isError"], false, "{answer}");
  assert_eq!(answer["structuredContent"]["options"]["backend"], "openrouter");
  assert!(vision.lock().unwrap().is_empty());
  assert_eq!(asked_of_openrouter(&service)[0]["model"], "qwen/qwen4-35b-a3b");
}

#[tokio::test]
async fn an_agent_s_call_no_backend_answers_is_answered_with_the_picture_and_the_question() {
  let (service, _) = service_vision(chat("", "stop")).await;
  let (answer, path) =
    tool_see(&service, serde_json::json!({"line": "chat", "reads": ["image", "pdf"]})).await;
  assert_eq!(answer["isError"], false, "{answer}");
  assert_eq!(answer["structuredContent"]["state"], "done");
  assert_eq!(answer["structuredContent"]["backend"]["name"], "caller");
  let chain = answer["structuredContent"]["chain"].as_array().unwrap();
  assert_eq!(chain.last().unwrap()["state"], "handed-off");
  let text = answer["content"][0]["text"].as_str().unwrap();
  assert!(text.contains("Question: who is shown?\n"), "{text}");
  assert!(text.contains(&format!("Source: {path} (image/png)\n")), "{text}");
  assert!(text.contains("- vision failed: the engine answered no words\n"), "{text}");
  assert_eq!(
    answer["content"][1],
    serde_json::json!({
      "type": "image",
      "data": base64::engine::general_purpose::STANDARD.encode(png()),
      "mimeType": "image/png",
    })
  );
}

#[tokio::test]
async fn a_shell_s_call_no_backend_answers_is_refused_with_every_rung_s_reason() {
  let (service, _) = service_vision(chat("", "stop")).await;
  let (answer, _) = tool_see(&service, serde_json::json!({"line": "shell"})).await;
  assert_eq!(answer["isError"], true, "{answer}");
  let text = answer["content"][0]["text"].as_str().unwrap();
  assert!(
    text.contains("caller skipped: the look did not ask for the caller's hand-off"),
    "{text}"
  );
}

#[test]
fn the_hand_off_is_asked_where_the_record_reads_the_mode_s_material() {
  use eye_server::tool::asks_hand_off;
  let pictures = serde_json::json!({"labels": {"line": "worker", "reads": ["image"]}});
  let documents = serde_json::json!({"labels": {"line": "worker", "reads": ["pdf"]}});
  let videos = serde_json::json!({"labels": {"line": "worker", "reads": ["video"]}});
  assert!(asks_hand_off(Mode::See, &pictures));
  assert!(asks_hand_off(Mode::Read, &pictures));
  assert!(!asks_hand_off(Mode::Watch, &pictures), "no harness reads a video in a tool's answer");
  assert!(asks_hand_off(Mode::Read, &documents));
  assert!(
    !asks_hand_off(Mode::See, &documents),
    "a see look hands a picture, which this model cannot read"
  );
  assert!(!asks_hand_off(Mode::See, &videos), "a model that reads only video reads no picture");
  assert!(!asks_hand_off(Mode::Read, &videos));
  assert!(
    !asks_hand_off(Mode::See, &serde_json::json!({"labels": {"line": "worker"}})),
    "a record naming no media is a run on a text-only model"
  );
  assert!(!asks_hand_off(Mode::See, &serde_json::json!({"holderName": "schedule"})));
}

/// A stand-in gate whose translator reads every original into the one English text given, keeping each body it was
/// asked with.
async fn stand_in_gate(english: &'static str) -> (String, Received) {
  let received: Received = Arc::default();
  let kept = received.clone();
  let router = Router::new().route(
    "/translations",
    post(move |Json(body): Json<Value>| {
      kept.lock().unwrap().push(body);
      async move { Json(serde_json::json!({"readings": [{"text": english, "whole": true}]})) }
    }),
  );
  (serve(router).await, received)
}

/// The text part of the first chat a stand-in was sent.
fn asked_text(received: &Received) -> String {
  let received = received.lock().unwrap();
  received[0]["messages"][0]["content"]
    .as_array()
    .and_then(|parts| parts.iter().find(|part| part["type"] == "text"))
    .and_then(|part| part["text"].as_str())
    .unwrap_or_default()
    .to_owned()
}

#[tokio::test]
async fn a_korean_question_reaches_the_model_in_english_and_asks_for_a_korean_answer() {
  let korean = korean(6);
  let (gate, translations) = stand_in_gate("What does the sign say?").await;
  let chats: Received = Arc::default();
  let kept = chats.clone();
  let reply: Reply = Arc::new(move |body| {
    kept.lock().unwrap().push(body.clone());
    serde_json::json!({"choices": [{"message": {"content": "an answer"}, "finish_reason": "stop"}]})
  });
  let (address, _) = stand_in(reply).await;
  let service = service_on(Some(address), None, Some(gate)).await;
  let client = EyeClient::new(&service.base).with_token(&service.token);
  let upload = client.upload(png(), "image/png").await.unwrap();
  let look = client
    .create(&upload_look(Mode::See, &korean.clone(), upload.id), 30_000)
    .await
    .unwrap();

  assert_eq!(look.state, "done", "{:?}", look.error);
  assert_eq!(look.question, korean, "the look keeps the question as the caller wrote it");
  assert_eq!(asked_text(&chats), "What does the sign say?\n\nAnswer in Korean.");
  let asked = translations.lock().unwrap()[0].clone();
  assert_eq!(asked["language"], "en");
  assert_eq!(asked["originals"][0], korean.as_str());
}

#[tokio::test]
async fn a_question_goes_as_written_where_no_gate_answers() {
  let korean = korean(4);
  let (_socket, nowhere) = silent();
  let chats: Received = Arc::default();
  let kept = chats.clone();
  let reply: Reply = Arc::new(move |body| {
    kept.lock().unwrap().push(body.clone());
    serde_json::json!({"choices": [{"message": {"content": "an answer"}, "finish_reason": "stop"}]})
  });
  let (address, _) = stand_in(reply).await;
  let service = service_on(Some(address), None, Some(nowhere)).await;
  let client = EyeClient::new(&service.base).with_token(&service.token);
  let upload = client.upload(png(), "image/png").await.unwrap();
  let look = client
    .create(&upload_look(Mode::See, &korean.clone(), upload.id), 30_000)
    .await
    .unwrap();

  assert_eq!(look.state, "done", "{:?}", look.error);
  assert_eq!(asked_text(&chats), format!("{korean}\n\nAnswer in Korean."));
}

#[test]
fn a_starting_server_closes_the_looks_a_stopped_one_left_open() {
  let dir = Scratch::new("left-open");
  let store = Store::open(&dir).unwrap();
  let look = || new_look(Mode::See, "who is shown?", vec![]);
  let queued = store.create_look(look(), &[], None).unwrap();
  let running = store.create_look(look(), &[], None).unwrap();
  store.set_running(running.id).unwrap();
  let stopped = store.create_look(look(), &[], None).unwrap();
  store.stop(stopped.id).unwrap();

  assert_eq!(store.close_left_open().unwrap(), vec![queued.id, running.id]);
  for id in [queued.id, running.id] {
    let closed = store.look(id).unwrap();
    assert_eq!(closed.state, "failed");
    assert_eq!(closed.error.as_deref(), Some("the unit stopped while the look stood"));
    assert!(closed.ended_at.is_some());
  }
  assert_eq!(store.look(stopped.id).unwrap().state, "stopped");
  assert!(store.close_left_open().unwrap().is_empty());
}

#[test]
fn a_store_of_an_earlier_shape_gains_the_newer_columns_and_keeps_its_looks_readable() {
  // A store made before a look kept its subject or its speech failure, holding a look recorded while a backend still named its node.
  let dir = Scratch::new("old-store");
  rusqlite::Connection::open(dir.join("eye.db"))
    .unwrap()
    .execute_batch(
      r#"create table looks (
         id integer primary key autoincrement, mode text not null, state text not null,
         question text not null, sources text not null, options text not null,
         backend text, chain text not null, answer text, speech text, frames text, pages text,
         usage text not null, error text, labels text not null,
         created_at integer not null, started_at integer, ended_at integer);
       insert into looks (mode, state, question, sources, options, backend, chain, usage, labels, created_at)
       values ('see', 'done', 'what?', '[]', '{}',
         '{"name":"local","node":"n6","model":null}',
         '[{"backend":"local","node":"n6","state":"answered","ms":12}]',
         '{}', '{}', 1);"#,
    )
    .unwrap();
  let store = Store::open(&dir).unwrap();
  let look = store.look(1).unwrap();
  assert_eq!(look.subject, None);
  assert!(!look.speech_failed);
  assert_eq!(look.backend.as_ref().unwrap().name, "local");
  assert_eq!(look.chain[0].backend, "local");
  assert_eq!(look.chain[0].state, "answered");
  assert_eq!(look.chain[0].ms, 12);
  let _ = Store::open(&dir).unwrap();
}

const KEYS: [(&str, &str); 4] = [
  ("key-agency", "agency"),
  ("key-asking", "asking"),
  ("key-other", "agent-a"),
  ("key-eye", "eye"),
];

/// A service whose data root names the account service at `address` and holds the unit's key, its relations
/// declared there as the unit declares them.
async fn judging(address: &str) -> (String, String, Scratch) {
  let base = Scratch::new("admission");
  let dir = base.join("eye");
  std::fs::create_dir_all(&dir).unwrap();
  std::fs::create_dir_all(base.join("env/identity")).unwrap();
  std::fs::write(base.join("env/identity/eye.token"), "key-eye\n").unwrap();
  std::fs::write(base.join("env/web.env"), format!("WEB_ADDRESS={address}\nWEB_TOKEN=account-token\n"))
    .unwrap();
  let settings = settings_at(&dir);
  let account = Account::of(&settings).unwrap().expect("an account service is named");
  account.declare_in_background("http://127.0.0.1:0".to_owned());
  let token = "test-token".to_string();
  let router = app(App {
    store: Store::open(&dir).unwrap(),
    token: Arc::new(token.clone()),
    settings: Arc::new(settings),
    account: Some(account),
  });
  (serve(router).await, token, base)
}

async fn asked(base: &str, method: reqwest::Method, path: &str, bearer: Option<&str>) -> (u16, Value) {
  let mut request = reqwest::Client::new().request(method.clone(), format!("{base}{path}"));
  if let Some(bearer) = bearer {
    request = request.bearer_auth(bearer);
  }
  if method == reqwest::Method::POST {
    request = request.header("content-type", "image/png").body(png());
  }
  let answer = request.send().await.unwrap();
  let status = answer.status().as_u16();
  (status, answer.json().await.unwrap_or(Value::Null))
}

#[test]
fn every_line_stands_inside_the_units_namespace_with_a_subject_the_account_service_takes() {
  let lines = designed().expect("the relations read");
  assert!(!lines.is_empty());
  let mut seen = Vec::new();
  for line in &lines {
    let asked = line.subject == "service:eye";
    assert!(asked || line.object.starts_with("eye/"), "{} is outside the namespace", line.object);
    assert!(!line.why.trim().is_empty() && line.why.is_ascii(), "{} has no English why", line.object);
    assert!(
      ["owner", "editor", "viewer", "member", "admin", "act_for"].contains(&line.relation.as_str()),
      "{} is no relation",
      line.relation
    );
    if line.object.ends_with(":*") {
      assert!(
        ["viewer", "editor", "member", "act_for"].contains(&line.relation.as_str()),
        "{}",
        line.object
      );
    }
    let subject = line.subject.as_str();
    assert!(
      subject.starts_with("service:")
        || subject.starts_with("common/looks:")
        || ["public:anyone", "user:*", "system:root"].contains(&subject),
      "{subject} is no subject a unit may declare"
    );
    let triple = (subject, line.relation.as_str(), line.object.as_str());
    assert!(!seen.contains(&triple), "{triple:?} stands twice");
    seen.push(triple);
  }
}

#[tokio::test]
async fn a_declared_units_key_reaches_what_its_lines_give_and_no_other_route() {
  use reqwest::Method;
  let account = account_service(&KEYS).await;
  let (base, token, _scratch) = judging(&account.address).await;
  let declared = account.declaration().await;

  assert_eq!(declared.key, "key-eye");
  let own: Vec<Value> = designed()
    .unwrap()
    .into_iter()
    .map(|line| serde_json::json!({ "subject": line.subject, "relation": line.relation, "object": line.object, "why": line.why }))
    .collect();
  assert_eq!(declared.lines, own);

  for key in ["key-agency", "key-asking"] {
    assert_eq!(asked(&base, Method::GET, "/looks", Some(key)).await.0, 200, "{key}");
    for path in ["/health", "/modes", "/events"] {
      assert_eq!(asked(&base, Method::GET, path, Some(key)).await.0, 403, "{key} {path}");
    }
  }
  let (status, upload) = asked(&base, Method::POST, "/uploads", Some("key-asking")).await;
  assert_eq!(status, 201, "{upload}");
  let kept = format!("/uploads/{}", upload["id"]);
  let content = format!("{kept}/content");
  assert_eq!(asked(&base, Method::GET, &content, Some("key-asking")).await.0, 200);
  assert_eq!(asked(&base, Method::DELETE, &kept, Some("key-asking")).await.0, 204);
  assert_eq!(asked(&base, Method::POST, "/uploads", Some("key-agency")).await.0, 403);
  for key in ["key-other", "key-unknown"] {
    let (status, said) = asked(&base, Method::GET, "/looks", Some(key)).await;
    assert_eq!((status, said["code"].as_str()), (403, Some("forbidden")), "{key}");
    assert_eq!(asked(&base, Method::POST, "/uploads", Some(key)).await.0, 403, "{key}");
  }
  account.checks();
  assert_eq!(asked(&base, Method::GET, "/health", Some(&token)).await.0, 200);
  assert_eq!(account.checks(), [], "the unit's token asks nobody");
  assert_eq!(asked(&base, Method::GET, "/looks", None).await.0, 401);
}

#[tokio::test]
async fn an_account_service_that_does_not_answer_admits_no_key_and_the_token_still_passes() {
  let (_socket, absent) = silent();
  let (base, token, _scratch) = judging(&absent).await;

  let (status, said) = asked(&base, reqwest::Method::GET, "/looks", Some("key-agency")).await;
  assert_eq!((status, said["code"].as_str()), (503, Some("unchecked")));
  assert_eq!(asked(&base, reqwest::Method::GET, "/looks", Some(&token)).await.0, 200);

  let standalone = service().await;
  assert_eq!(asked(&standalone.base, reqwest::Method::GET, "/looks", Some("key-agency")).await.0, 401);
}

#[tokio::test]
async fn the_units_refused_key_is_left_off_once_and_no_other_answer_is_asked_again() {
  let account = account_service(&KEYS).await;
  let (base, _, _scratch) = judging(&account.address).await;
  account.declaration().await;
  let keyed = bmo_app_testing::Check {
    key: "key-agency".to_owned(),
    asker: Some("key-eye".to_owned()),
  };
  let plain = bmo_app_testing::Check {
    asker: None,
    ..keyed.clone()
  };

  account.answer_keyed(axum::http::StatusCode::INTERNAL_SERVER_ERROR);
  account.checks();
  assert_eq!(asked(&base, reqwest::Method::GET, "/looks", Some("key-agency")).await.0, 503);
  assert_eq!(account.checks(), std::slice::from_ref(&keyed));

  for refusal in [axum::http::StatusCode::UNAUTHORIZED, axum::http::StatusCode::FORBIDDEN] {
    account.answer_keyed(refusal);
    assert_eq!(asked(&base, reqwest::Method::GET, "/looks", Some("key-agency")).await.0, 200);
    assert_eq!(account.checks(), [keyed.clone(), plain.clone()], "{refusal}");
  }
}

const SAID: &str = "the meeting starts at nine";
const HUB_ERROR: &str = "hub-broke-marker";
const WATCHED: &str = "what happens here?";

/// A stand-in jake hub answering every exec with `status` and `body`.
async fn stand_in_hub(status: axum::http::StatusCode, body: String) -> String {
  serve(Router::new().route("/exec", post(move || async move { (status, body) }))).await
}

/// A hub whose node answers the transcript `text`, as one chunk of the exec's stream.
async fn hub_hearing(text: &str) -> String {
  let transcript = serde_json::json!({"text": text, "language": "en"}).to_string();
  let chunk = base64::engine::general_purpose::STANDARD.encode(transcript);
  let event = serde_json::json!({"chunk": {"base64": chunk}});
  stand_in_hub(axum::http::StatusCode::OK, format!("data: {event}\n\n")).await
}

/// A one-second video with a sound track written to `video`.
fn make_sound_clip(video: &std::path::Path) {
  let made = std::process::Command::new("/usr/bin/ffmpeg")
    .args(["-v", "error", "-f", "lavfi", "-i", "testsrc=duration=1:size=64x64:rate=5"])
    .args(["-f", "lavfi", "-i", "sine=duration=1", "-pix_fmt", "yuv420p", "-shortest"])
    .arg(video)
    .status()
    .unwrap();
  assert!(made.success());
}

/// A service that watches videos, its speech read through `hub`, with what its model is sent kept.
async fn watching(hub: Option<String>) -> (Service, Received) {
  let (address, received) = stand_in(counting()).await;
  let service = service_built(Some(address), None, None, Some("/usr/bin/ffmpeg"), hub).await;
  (service, received)
}

/// One `watch` look at the video `make` writes, held until it ends.
async fn watched(service: &Service, make: fn(&std::path::Path)) -> Look {
  let clip = service.dir.join("watched.mp4");
  make(&clip);
  let client = service.client();
  let upload = client.upload(std::fs::read(&clip).unwrap(), "video/mp4").await.unwrap();
  let look = client.create(&upload_look(Mode::Watch, WATCHED, upload.id), 30_000).await.unwrap();
  assert_eq!(look.state, "done", "{:?}", look.error);
  look
}

#[tokio::test(flavor = "multi_thread")]
async fn a_watch_of_a_video_with_speech_asks_the_model_with_the_transcript() {
  let (service, received) = watching(Some(hub_hearing(SAID).await)).await;
  let look = watched(&service, make_sound_clip).await;
  assert_eq!(asked_text(&received), format!("{WATCHED}\n\n[Speech transcript]\n{SAID}"));
  assert_eq!(look.speech.unwrap().text, SAID);
  assert!(!look.speech_failed);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_watch_of_a_video_with_no_sound_track_asks_the_question_alone() {
  let (service, received) = watching(None).await;
  let look = watched(&service, crate::ground::make_clip).await;
  assert_eq!(asked_text(&received), WATCHED);
  assert!(look.speech.is_none());
  assert!(!look.speech_failed);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_watch_of_a_sound_track_with_no_words_asks_the_question_alone() {
  let (service, received) = watching(Some(hub_hearing("").await)).await;
  let look = watched(&service, make_sound_clip).await;
  assert_eq!(asked_text(&received), WATCHED);
  assert!(look.speech.is_none());
  assert!(!look.speech_failed);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_watch_whose_speech_is_not_transcribed_answers_from_the_picture_and_keeps_the_error_to_itself() {
  let hub = stand_in_hub(axum::http::StatusCode::INTERNAL_SERVER_ERROR, HUB_ERROR.into()).await;
  let (service, received) = watching(Some(hub)).await;
  let look = watched(&service, make_sound_clip).await;
  assert_eq!(asked_text(&received), WATCHED);
  assert!(look.speech_failed);
  assert!(!serde_json::to_string(&look).unwrap().contains(HUB_ERROR));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_watch_call_says_beside_its_answer_that_the_speech_was_not_transcribed() {
  let hub = stand_in_hub(axum::http::StatusCode::INTERNAL_SERVER_ERROR, HUB_ERROR.into()).await;
  let (service, _) = watching(Some(hub)).await;
  let shell = serde_json::json!({"line": "shell"});
  let called = async |name: &str, make: fn(&std::path::Path)| {
    let clip = service.dir.join(name);
    make(&clip);
    let path = std::fs::canonicalize(&clip).unwrap().to_string_lossy().to_string();
    tool_call(&service, "eye/watch", serde_json::json!({"path": path}), shell.clone()).await
  };

  let unheard = called("sound.mp4", make_sound_clip).await;
  let answer = &unheard["structuredContent"]["answer"]["text"];
  assert_eq!(unheard["content"][0]["text"], *answer, "{unheard}");
  assert_eq!(unheard["content"][1]["text"], eye_server::tool::SPEECH_FAILED, "{unheard}");

  let silent = called("silent.mp4", crate::ground::make_clip).await;
  assert_eq!(silent["content"].as_array().unwrap().len(), 1, "{silent}");
}
