//! The routes `docs/api.md` states, answered against stand-in backends: a look walks its chain, records what
//! every rung did, and answers from the first that does.

use std::sync::{Arc, Mutex};

use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use bmo_eye_client::*;
use eye_server::admission::{Account, designed};
use eye_server::config::Settings;
use eye_server::routes::{App, app};
use eye_server::store::Store;
use serde_json::Value;

/// What a stand-in answers a chat with, made from the request it was sent.
type Reply = Arc<dyn Fn(&Value) -> Value + Send + Sync>;

/// The requests a stand-in was sent, in order.
type Received = Arc<Mutex<Vec<Value>>>;

/// A stand-in for one chat backend, a local engine node or OpenRouter: it says it reads pictures, answers every
/// chat with what `reply` makes of it, and keeps every request.
async fn stand_in(reply: Reply) -> (String, Received) {
  stand_in_reporting(reply, true).await
}

/// A stand-in node whose `/health` says whether it reads pictures as `images` has it.
async fn stand_in_reporting(reply: Reply, images: bool) -> (String, Received) {
  let received: Received = Arc::default();
  let kept = received.clone();
  let chat = post(move |Json(body): Json<Value>| {
    let answer = reply(&body);
    kept.lock().unwrap().push(body);
    async move { Json(answer) }
  });
  let router = Router::new()
    .route(
      "/health",
      get(move || async move { Json(serde_json::json!({"status": "ok", "images": images})) }),
    )
    .route("/v1/chat/completions", chat.clone())
    .route("/chat/completions", chat);
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let addr = listener.local_addr().unwrap();
  tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
  (format!("{addr}"), received)
}

/// A stand-in node that holds every request it is sent until the test releases it, so a test can keep the
/// node busy while another look arrives. The receiver fires once a request is held; the gates hand out
/// the releases, each letting one held request answer.
async fn stand_in_held(
  reply: Reply,
) -> (
  String,
  Received,
  tokio::sync::mpsc::Receiver<()>,
  Arc<Mutex<Vec<tokio::sync::oneshot::Sender<()>>>>,
) {
  let received: Received = Arc::default();
  let kept = received.clone();
  let gates: Arc<Mutex<Vec<tokio::sync::oneshot::Sender<()>>>> = Arc::default();
  let g = gates.clone();
  let (held_tx, held_rx) = tokio::sync::mpsc::channel(8);
  let chat = post(move |Json(body): Json<Value>| {
    let answer = reply(&body);
    let kept = kept.clone();
    let g = g.clone();
    let held_tx = held_tx.clone();
    async move {
      kept.lock().unwrap().push(body);
      let (release_tx, release_rx) = tokio::sync::oneshot::channel();
      g.lock().unwrap().push(release_tx);
      let _ = held_tx.send(()).await;
      let _ = release_rx.await;
      Json(answer)
    }
  });
  let router = Router::new()
    .route("/health", get(|| async { Json(serde_json::json!({"status": "ok", "images": true})) }))
    .route("/v1/chat/completions", chat.clone())
    .route("/chat/completions", chat);
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let addr = listener.local_addr().unwrap();
  tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
  (format!("{addr}"), received, held_rx, gates)
}

/// A reply that counts the pictures it was sent, as a local engine's timing block reports them.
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

/// The settings of a service whose store stands in `dir`, every other key at its default.
fn settings_at(dir: &std::path::Path) -> Settings {
  Settings::parse(&format!(
    "listen = \"127.0.0.1:0\"\nroot = {root:?}\ntoken_file = {token:?}\n[hosted.openrouter]\nenabled = false\n[hosted.gemini]\nenabled = false\n",
    root = dir.to_string_lossy(),
    token = dir.join("token").to_string_lossy(),
  ))
  .unwrap()
}

/// A service whose chain is the stand-in local engine nodes named, then a stand-in OpenRouter where one is given.
pub(crate) struct Service {
  pub(crate) base: String,
  pub(crate) token: String,
  pub(crate) dir: std::path::PathBuf,
  openrouter: Option<Received>,
}

pub(crate) async fn service_with(nodes: Vec<(&str, Reply)>, openrouter: Option<Reply>) -> Service {
  let mut addrs = Vec::new();
  for (name, reply) in nodes {
    let (address, _) = stand_in(reply).await;
    addrs.push((name.to_string(), address));
  }
  service_on(addrs, openrouter, None, None).await
}

/// A service over one stand-in local node, with the ffmpeg program the look runs set to the one named.
pub(crate) async fn service_running(reply: Reply, ffmpeg: &str) -> Service {
  let (address, _) = stand_in(reply).await;
  service_built(vec![node("stand-in", address, false)], None, None, Some(ffmpeg)).await
}

/// A service whose one node is set up at an address nothing answers on.
async fn service_with_node_nobody_answers() -> Service {
  let unused = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
  let address = unused.local_addr().unwrap().to_string();
  drop(unused);
  service_on(Vec::new(), None, Some(address), None).await
}

/// A service over the local nodes named by their addresses, so a test can stand one of them up itself
/// (a node that holds its requests, say) and still share the rest of the harness.
async fn service_on(
  nodes: Vec<(String, String)>,
  openrouter: Option<Reply>,
  silent_node: Option<String>,
  gate: Option<String>,
) -> Service {
  let mut named: Vec<eye_server::config::Node> =
    nodes.into_iter().map(|(name, address)| node(&name, address, false)).collect();
  if let Some(address) = silent_node {
    named.push(node("silent", address, false));
  }
  service_built(named, openrouter, gate, None).await
}

/// A local node's settings, the way a stand-in answers on `address`.
fn node(name: &str, address: String, images: bool) -> eye_server::config::Node {
  eye_server::config::Node {
    name: name.into(),
    address,
    model: "qwen3.8-flash-next-iq3_s".into(),
    key_file: "/dev/null".into(),
    images,
  }
}

/// A service over the local nodes' settings as given.
async fn service_built(
  nodes: Vec<eye_server::config::Node>,
  openrouter: Option<Reply>,
  gate: Option<String>,
  ffmpeg: Option<&str>,
) -> Service {
  static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
  let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
  // The service's folder stands beside an env folder naming a stand-in receiver, which is where a call reads it:
  // it answers every agent the folder the service stands in and a call naming none as the real one does.
  let base = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
    .join(format!("bmo-eye-test-{}-{n}", std::process::id()));
  let _ = std::fs::remove_dir_all(&base);
  std::fs::create_dir_all(base.join("eye")).unwrap();
  std::fs::create_dir_all(base.join("env")).unwrap();
  let dir = std::fs::canonicalize(base.join("eye")).unwrap();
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
  settings.local.nodes = nodes;
  settings.hosted.openrouter.enabled = openrouter.is_some();
  let openrouter = match openrouter {
    Some(reply) => {
      let (address, received) = stand_in(reply).await;
      let key = dir.join("openrouter.key");
      std::fs::write(&key, "test-key").unwrap();
      settings.hosted.openrouter.address = format!("http://{address}");
      settings.hosted.openrouter.key_file = key.to_string_lossy().to_string();
      settings.hosted.openrouter.model = Some("qwen/qwen3.7-flash".into());
      Some(received)
    }
    None => None,
  };
  settings.hosted.gemini.enabled = false;
  settings.speech.enabled = false;
  if let Some(address) = gate {
    let token = dir.join("gate.token");
    std::fs::write(&token, "gate-token").unwrap();
    settings.gate.address = Some(format!("http://{address}"));
    settings.gate.token_file = token.to_string_lossy().to_string();
  }
  let store = Store::open(&dir).unwrap();
  let token = "test-token".to_string();
  let pool = Arc::new(eye_server::pool::NodePool::new(eye_server::chain::local_rungs(&settings)));
  let router = app(App {
    settings: Arc::new(settings),
    store,
    token: Arc::new(token.clone()),
    pool,
    account: None,
  });
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let addr = listener.local_addr().unwrap();
  tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
  Service {
    base: format!("http://{addr}"),
    token,
    dir,
    openrouter,
  }
}

async fn service() -> (String, String, std::path::PathBuf) {
  let s = service_with(vec![("stand-in", counting())], None).await;
  (s.base, s.token, s.dir)
}

/// One `see` look at one picture, with the options given, held until it ends.
async fn see(service: &Service, options: NewOptions) -> Look {
  let client = EyeClient::new(&service.base).with_token(&service.token);
  let upload = client.upload(png(), "image/png").await.unwrap();
  client
    .create(
      &NewLook {
        mode: Mode::See,
        question: "who is shown?".into(),
        sources: vec![SourceRef::Upload {
          upload_id: upload.id,
        }],
        options,
        labels: Default::default(),
        agent: None,
      },
      30_000,
    )
    .await
    .unwrap()
}

/// One `read` look at one picture, with the options given, held until it ends.
async fn read(service: &Service, options: NewOptions) -> Look {
  let client = EyeClient::new(&service.base).with_token(&service.token);
  let upload = client.upload(png(), "image/png").await.unwrap();
  client
    .create(
      &NewLook {
        mode: Mode::Read,
        question: "what is written?".into(),
        sources: vec![SourceRef::Upload {
          upload_id: upload.id,
        }],
        options,
        labels: Default::default(),
        agent: None,
      },
      30_000,
    )
    .await
    .unwrap()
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

#[tokio::test]
async fn a_look_walks_its_chain_and_records_every_rung() {
  let (base, token, dir) = service().await;
  let client = EyeClient::new(&base).with_token(&token);
  let upload = client.upload(png(), "image/png").await.unwrap();
  let look = client
    .create(
      &NewLook {
        mode: Mode::See,
        question: "what is shown?".into(),
        sources: vec![SourceRef::Upload {
          upload_id: upload.id,
        }],
        options: NewOptions::default(),
        labels: Default::default(),
        agent: None,
      },
      30_000,
    )
    .await
    .unwrap();
  assert_eq!(look.state, "done", "{:?}", look.error);
  assert_eq!(look.backend.as_ref().unwrap().name, "local");
  assert_eq!(look.backend.as_ref().unwrap().node.as_deref(), Some("stand-in"));
  assert_eq!(look.chain[0].state, "answered");
  assert!(look.answer.unwrap().text.contains("1 pictures"));
  assert_eq!(look.usage.prompt_tokens, Some(307));
  let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn an_upload_is_taken_up_to_its_ceiling_and_refused_over_it() {
  let (base, token, dir) = service().await;
  let client = EyeClient::new(&base).with_token(&token);
  let mut picture = png();
  picture.resize(3 * 1024 * 1024, 0);
  let upload = client.upload(picture, "image/png").await.unwrap();
  assert_eq!(upload.bytes, 3 * 1024 * 1024);
  let mut picture = png();
  picture.resize(21 * 1024 * 1024, 0);
  let err = client.upload(picture, "image/png").await.unwrap_err();
  assert!(err.starts_with("413 too-large"), "{err}");
  let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_look_without_a_token_is_refused() {
  let (base, _, dir) = service().await;
  let client = EyeClient::new(&base);
  let err = client.health().await.unwrap_err();
  assert!(err.contains("401"), "{err}");
  let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_body_that_does_not_read_answers_bad_request_with_a_code_and_an_error() {
  let (base, token, dir) = service().await;
  let answer = reqwest::Client::new()
    .request(reqwest::Method::POST, format!("{base}/looks"))
    .header("content-type", "application/json")
    .bearer_auth(&token)
    .body(r#"{"mode": "see", "question": "what is shown?", "sources": [{"kind": "upload"}]}"#)
    .send()
    .await
    .unwrap();
  assert_eq!(answer.status().as_u16(), 400, "{answer:?}");
  let why = serde_json::from_str::<Failure>(&answer.text().await.unwrap()).unwrap();
  assert_eq!(why.code, "bad-request", "{why:?}");
  assert!(why.error.contains("sources[0]"), "{why:?}");
  assert!(why.error.contains("upload"), "{why:?}");
  let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_query_that_does_not_read_answers_bad_request_with_a_code_and_an_error() {
  let (base, token, dir) = service().await;
  let answer = reqwest::Client::new()
    .request(reqwest::Method::GET, format!("{base}/looks?limit=not-a-number"))
    .bearer_auth(&token)
    .send()
    .await
    .unwrap();
  assert_eq!(answer.status().as_u16(), 400, "{answer:?}");
  let why = serde_json::from_str::<Failure>(&answer.text().await.unwrap()).unwrap();
  assert_eq!(why.code, "bad-request", "{why:?}");
  assert!(why.error.contains("limit"), "{why:?}");
  let _ = std::fs::remove_dir_all(dir);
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
async fn a_look_id_that_is_not_a_number_answers_no_route() {
  let (base, token, dir) = service().await;
  let http = reqwest::Client::new();
  let answer = http
    .request(reqwest::Method::GET, format!("{base}/looks/not-a-number"))
    .bearer_auth(&token)
    .send()
    .await
    .unwrap();
  refused(answer, 404, "no-route", "not-a-number").await;
  let answer = http
    .request(reqwest::Method::DELETE, format!("{base}/looks/not-a-number"))
    .bearer_auth(&token)
    .send()
    .await
    .unwrap();
  refused(answer, 404, "no-route", "not-a-number").await;
  let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn an_upload_id_that_is_not_a_number_answers_no_route() {
  let (base, token, dir) = service().await;
  let http = reqwest::Client::new();
  let answer = http
    .request(reqwest::Method::GET, format!("{base}/uploads/not-a-number/content"))
    .bearer_auth(&token)
    .send()
    .await
    .unwrap();
  refused(answer, 404, "no-route", "not-a-number").await;
  let answer = http
    .request(reqwest::Method::DELETE, format!("{base}/uploads/not-a-number"))
    .bearer_auth(&token)
    .send()
    .await
    .unwrap();
  refused(answer, 404, "no-route", "not-a-number").await;
  let _ = std::fs::remove_dir_all(dir);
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
  let (base, token, dir) = service().await;
  let client = EyeClient::new(&base).with_token(&token);
  let whole = marked(300);
  let upload = client.upload(whole.clone(), "image/png").await.unwrap();
  let part = read_span(&base, &token, upload.id, "bytes=4-11").await;
  assert_eq!(part.status().as_u16(), 206, "{part:?}");
  assert!(carries(&part, "content-range", "bytes 4-11/300"), "{part:?}");
  assert!(carries(&part, "accept-ranges", "bytes"), "{part:?}");
  assert_eq!(part.bytes().await.unwrap().to_vec(), whole[4..12].to_vec());
  let rest = read_span(&base, &token, upload.id, "bytes=290-").await;
  assert_eq!(rest.status().as_u16(), 206, "{rest:?}");
  assert!(carries(&rest, "content-range", "bytes 290-299/300"), "{rest:?}");
  assert_eq!(rest.bytes().await.unwrap().to_vec(), whole[290..].to_vec());
  let past = read_span(&base, &token, upload.id, "bytes=1000-2000").await;
  assert_eq!(past.status().as_u16(), 200, "{past:?}");
  assert_eq!(past.bytes().await.unwrap().to_vec(), whole);
  let unread = read_span(&base, &token, upload.id, "not-a-range").await;
  assert_eq!(unread.status().as_u16(), 200, "{unread:?}");
  assert_eq!(unread.bytes().await.unwrap().to_vec(), whole);
  let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_look_with_more_sources_than_its_mode_takes_answers_too_large() {
  let (base, token, dir) = service().await;
  let client = EyeClient::new(&base).with_token(&token);
  let one = client.upload(png(), "image/png").await.unwrap();
  let two = client.upload(png(), "image/png").await.unwrap();
  let pair = vec![SourceRef::Upload { upload_id: one.id }, SourceRef::Upload { upload_id: two.id }];
  let err = client
    .create(
      &NewLook {
        mode: Mode::Watch,
        question: "what is this?".into(),
        sources: pair,
        options: NewOptions::default(),
        labels: Default::default(),
        agent: None,
      },
      0,
    )
    .await
    .unwrap_err();
  assert!(err.contains("413 too-large"), "{err}");
  assert!(err.contains("watch takes at most 1"), "{err}");
  let many = (0..17).map(|_| SourceRef::Upload { upload_id: one.id }).collect();
  let err = client
    .create(
      &NewLook {
        mode: Mode::See,
        question: "what is shown?".into(),
        sources: many,
        options: NewOptions::default(),
        labels: Default::default(),
        agent: None,
      },
      0,
    )
    .await
    .unwrap_err();
  assert!(err.contains("413 too-large"), "{err}");
  assert!(err.contains("see takes at most 16"), "{err}");
  let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_question_over_its_ceiling_answers_bad_request() {
  let (base, token, dir) = service().await;
  let client = EyeClient::new(&base).with_token(&token);
  let upload = client.upload(png(), "image/png").await.unwrap();
  let err = client
    .create(
      &NewLook {
        mode: Mode::See,
        question: "a".repeat(8001),
        sources: vec![SourceRef::Upload {
          upload_id: upload.id,
        }],
        options: NewOptions::default(),
        labels: Default::default(),
        agent: None,
      },
      0,
    )
    .await
    .unwrap_err();
  assert!(err.contains("400 bad-request"), "{err}");
  assert!(err.contains("characters"), "{err}");
  let _ = std::fs::remove_dir_all(dir);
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

#[tokio::test]
async fn a_mode_refuses_an_option_it_does_not_take() {
  let (base, token, dir) = service().await;
  let body = r#"{"mode": "see", "question": "what is shown?", "sources": [{"kind": "upload", "uploadId": 1}], "options": {"fps": 2}}"#;
  refused(take_in(&base, &token, body).await, 400, "bad-request", "fps").await;
  let body = r#"{"mode": "see", "question": "what is shown?", "sources": [{"kind": "upload", "uploadId": 1}], "options": {"colour": "red"}}"#;
  refused(take_in(&base, &token, body).await, 400, "bad-request", "colour").await;
  let body = r#"{"mode": "read", "question": "what is written?", "sources": [{"kind": "path", "path": "/p"}], "options": {"speech": false}}"#;
  refused(take_in(&base, &token, body).await, 400, "bad-request", "speech").await;
  let body = r#"{"mode": "see", "question": "what is shown?", "sources": [{"kind": "upload", "uploadId": 1}], "options": {"maxTokens": 4096}}"#;
  refused(take_in(&base, &token, body).await, 400, "bad-request", "maxTokens").await;
  let body = r#"{"mode": "watch", "question": "what is seen?", "sources": [{"kind": "path", "path": "/v"}], "options": {"maxTokens": 4096}}"#;
  refused(take_in(&base, &token, body).await, 400, "bad-request", "maxTokens").await;
  let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn an_option_out_of_its_shape_answers_bad_request() {
  let (base, token, dir) = service().await;
  let body = r#"{"mode": "watch", "question": "what is this?", "sources": [{"kind": "path", "path": "/v"}], "options": {"fps": 0.01}}"#;
  refused(take_in(&base, &token, body).await, 400, "bad-request", "fps").await;
  let body = r#"{"mode": "watch", "question": "what is this?", "sources": [{"kind": "path", "path": "/v"}], "options": {"maxFrames": 1025}}"#;
  refused(take_in(&base, &token, body).await, 400, "bad-request", "maxFrames").await;
  let body = r#"{"mode": "see", "question": "what is shown?", "sources": [{"kind": "upload", "uploadId": 1}], "options": {"format": "yaml"}}"#;
  refused(take_in(&base, &token, body).await, 400, "bad-request", "format").await;
  let body = r#"{"mode": "see", "question": "what is shown?", "sources": [{"kind": "upload", "uploadId": 1}], "options": {"detail": "medium"}}"#;
  refused(take_in(&base, &token, body).await, 400, "bad-request", "detail").await;
  let body = r#"{"mode": "read", "question": "what is written?", "sources": [{"kind": "path", "path": "/p"}], "options": {"pages": [0]}}"#;
  refused(take_in(&base, &token, body).await, 400, "bad-request", "pages").await;
  let body = r#"{"mode": "read", "question": "what is written?", "sources": [{"kind": "path", "path": "/p"}], "options": {"language": "not a tag"}}"#;
  refused(take_in(&base, &token, body).await, 400, "bad-request", "BCP").await;
  let body = r#"{"mode": "read", "question": "what is written?", "sources": [{"kind": "path", "path": "/p"}], "options": {"maxTokens": 0}}"#;
  refused(take_in(&base, &token, body).await, 400, "bad-request", "maxTokens").await;
  let body = r#"{"mode": "read", "question": "what is written?", "sources": [{"kind": "path", "path": "/p"}], "options": {"maxTokens": 8193}}"#;
  refused(take_in(&base, &token, body).await, 400, "bad-request", "maxTokens").await;
  for (options, word) in [
    (r#"{"backend": "gemini"}"#, "backend is local or openrouter"),
    (r#"{"model": ""}"#, "model is an OpenRouter model id"),
    (r#"{"model": "qwen/a model"}"#, "model is an OpenRouter model id"),
    (r#"{"backend": "local", "model": "qwen/qwen3.7-flash"}"#, "set in the settings"),
  ] {
    let body = format!(
      r#"{{"mode": "see", "question": "what is shown?", "sources": [{{"kind": "upload", "uploadId": 1}}], "options": {options}}}"#
    );
    refused(take_in(&base, &token, &body).await, 400, "bad-request", word).await;
  }
  let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_look_asking_some_options_runs_with_their_defaults() {
  let service = service_with(vec![("stand-in", counting())], None).await;
  let look = see(
    &service,
    NewOptions {
      format: Some("markdown".into()),
      ..NewOptions::default()
    },
  )
  .await;
  assert_eq!(look.state, "done", "{:?}", look.error);
  assert_eq!(look.options.format, "markdown");
  assert_eq!(look.options.detail.as_deref(), Some("high"));
  assert_eq!(look.options.fps, 1.0);
  assert_eq!(look.options.max_frames, 12);
  assert_eq!(look.options.language, "ko");
  assert_eq!(look.options.max_tokens, 4096, "a read's answer has room for a dense page by default");
  assert!(look.options.speech && look.options.tables && !look.options.hand_off);
  let _ = std::fs::remove_dir_all(service.dir);
}

#[tokio::test]
async fn a_mode_refuses_what_it_does_not_read() {
  let (base, token, dir) = service().await;
  let client = EyeClient::new(&base).with_token(&token);
  let upload = client.upload(png(), "image/png").await.unwrap();
  let path = dir.join("not-a-video.txt");
  std::fs::write(&path, "text").unwrap();
  let err = client
    .create(
      &NewLook {
        mode: Mode::Watch,
        question: "what is this?".into(),
        sources: vec![SourceRef::Path {
          path: path.to_string_lossy().to_string(),
        }],
        options: NewOptions::default(),
        labels: Default::default(),
        agent: Some("agent-a".into()),
      },
      0,
    )
    .await
    .unwrap_err();
  assert!(err.contains("unsupported-source"), "{err}");
  assert!(client.look(upload.id).await.is_err());
  let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn the_modes_answer_the_chain_that_stands() {
  let (base, token, dir) = service().await;
  let client = EyeClient::new(&base).with_token(&token);
  let modes = client.modes().await.unwrap();
  assert_eq!(modes.len(), 3);
  let see = modes.iter().find(|m| m.mode == "see").unwrap();
  assert_eq!(see.chain[0].name, "local");
  assert_eq!(see.chain[0].state, "ready");
  assert_eq!(see.chain.last().unwrap().name, "caller");
  let _ = std::fs::remove_dir_all(dir);
}

/// The first local rung of the `see` chain of a service over one node whose health answers `health_images`
/// (`None` where nothing answers) and whose settings say `images`.
async fn local_rung_of_node(health_images: Option<bool>, images: bool) -> ChainRung {
  let address = match health_images {
    Some(reports) => stand_in_reporting(counting(), reports).await.0,
    None => {
      let unused = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
      let address = unused.local_addr().unwrap().to_string();
      drop(unused);
      address
    }
  };
  let service = service_built(vec![node("n", address, images)], None, None, None).await;
  let client = EyeClient::new(&service.base).with_token(&service.token);
  let modes = client.modes().await.unwrap();
  let see = modes.into_iter().find(|m| m.mode == "see").unwrap();
  let _ = std::fs::remove_dir_all(&service.dir);
  see.chain.into_iter().next().unwrap()
}

#[tokio::test]
async fn a_node_whose_health_says_no_pictures_stands_where_its_settings_say_it_reads_them() {
  let rung = local_rung_of_node(Some(false), true).await;
  assert_eq!(rung.state, "ready", "{rung:?}");
  assert!(rung.reason.is_none(), "{rung:?}");
}

#[tokio::test]
async fn a_node_whose_health_says_no_pictures_is_down_where_its_settings_do_not_say_otherwise() {
  let rung = local_rung_of_node(Some(false), false).await;
  assert_eq!(rung.state, "down", "{rung:?}");
  assert_eq!(rung.reason.as_deref(), Some("the node reads no pictures"));
}

#[tokio::test]
async fn a_node_nothing_answers_for_is_down_though_its_settings_say_it_reads_pictures() {
  let rung = local_rung_of_node(None, true).await;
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
async fn the_health_answer_reports_the_service_that_stands() {
  let (base, token, dir) = service().await;
  let client = EyeClient::new(&base).with_token(&token);
  let health = client.health().await.unwrap();
  assert!(health.ready, "a stand-in node that reads pictures leaves the service standing");
  assert!(health.reason.is_none(), "{health:?}");
  assert_eq!(health.version, eye_server::VERSION, "{health:?}");
  let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_service_with_no_backend_set_up_stands_for_the_caller_s_own_vision() {
  let service = service_with(Vec::new(), None).await;
  let client = EyeClient::new(&service.base).with_token(&service.token);
  let health = client.health().await.unwrap();
  assert!(health.ready, "{health:?}");
  assert!(health.reason.is_none(), "{health:?}");
}

#[tokio::test]
async fn a_service_whose_backends_cannot_be_reached_answers_not_ready_and_still_takes_the_look() {
  let service = service_with_node_nobody_answers().await;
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
  let look = client
    .create(
      &NewLook {
        mode: Mode::See,
        question: "what is shown?".into(),
        sources: vec![SourceRef::Upload {
          upload_id: upload.id,
        }],
        options: NewOptions::default(),
        labels: Default::default(),
        agent: None,
      },
      0,
    )
    .await
    .unwrap();
  assert!(look.id > 0, "the look stands in the service: {look:?}");
  let _ = std::fs::remove_dir_all(service.dir);
}

#[tokio::test]
async fn a_store_that_cannot_be_read_refuses_a_look_with_the_wait() {
  let (base, token, dir) = service().await;
  close_store(&dir);
  let client = EyeClient::new(&base).with_token(&token);
  let health = client.health().await.unwrap();
  assert!(!health.ready, "{health:?}");
  assert!(
    health.reason.as_deref().unwrap_or_default().contains("upload folder"),
    "the store's own sentence says where it cannot be read: {health:?}",
  );
  let answer = reqwest::Client::new()
    .request(reqwest::Method::POST, format!("{base}/looks"))
    .bearer_auth(&token)
    .header("content-type", "application/json")
    .body(
      r#"{"mode": "see", "question": "what is shown?", "sources": [{"kind": "upload", "uploadId": 1}]}"#,
    )
    .send()
    .await
    .unwrap();
  assert!(carries(&answer, "retry-after", "5"), "{answer:?}");
  refused(answer, 503, "not-ready", "upload folder").await;
  open_store(&dir);
  let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn an_answer_cut_before_its_json_document_fails_its_rung_and_the_next_answers() {
  let service = service_with(
    vec![
      ("first", chat("```json\n", "length")),
      ("second", chat("```json\n{\"people\": []}\n```", "stop")),
    ],
    None,
  )
  .await;
  let look = see(&service, json_format()).await;
  assert_eq!(look.state, "done", "{:?}", look.error);
  assert_eq!(look.chain[0].state, "failed");
  assert_eq!(look.chain[0].reason.as_deref(), Some("the answer holds no JSON document"));
  assert_eq!(look.backend.as_ref().unwrap().node.as_deref(), Some("second"));
  let answer = look.answer.unwrap();
  assert_eq!(answer.text, "{\"people\": []}");
  assert_eq!(answer.format, "json");
  assert!(!answer.truncated);
  let _ = std::fs::remove_dir_all(service.dir);
}

#[tokio::test]
async fn an_answer_cut_with_words_is_kept_and_marked_at_its_cap() {
  let service = service_with(vec![("first", chat("half a receipt", "length"))], None).await;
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
  assert_eq!(look.backend.as_ref().unwrap().node.as_deref(), Some("first"));
  let _ = std::fs::remove_dir_all(service.dir);
}

#[tokio::test]
async fn a_json_answer_cut_where_it_still_reads_is_kept() {
  let service = service_with(vec![("first", chat("[{\"people\": []}]", "length"))], None).await;
  let look = see(&service, json_format()).await;
  assert_eq!(look.state, "done", "{:?}", look.error);
  let answer = look.answer.unwrap();
  assert_eq!(answer.text, "[{\"people\": []}]");
  assert!(answer.truncated);
  assert_eq!(look.chain[0].state, "answered");
  let _ = std::fs::remove_dir_all(service.dir);
}

#[tokio::test]
async fn an_answer_cut_with_no_words_fails_its_rung() {
  let service = service_with(vec![("first", chat("", "length"))], None).await;
  let look = see(&service, NewOptions::default()).await;
  assert_eq!(look.state, "failed");
  assert_eq!(look.chain[0].state, "failed");
  assert_eq!(look.chain[0].reason.as_deref(), Some("the answer was cut at the 600-token cap"));
  assert!(look.answer.is_none());
  let _ = std::fs::remove_dir_all(service.dir);
}

#[tokio::test]
async fn a_read_look_asks_its_node_for_the_default_cap_or_the_one_it_was_given() {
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
    let service = service_on(vec![("stand-in".into(), address)], None, None, None).await;
    let look = read(&service, options).await;
    assert_eq!(look.state, "done", "{:?}", look.error);
    assert_eq!(look.options.max_tokens, expected);
    let asked = received.lock().unwrap();
    assert_eq!(asked[0]["max_tokens"], serde_json::json!(expected));
    let _ = std::fs::remove_dir_all(service.dir);
  }
}

#[tokio::test]
async fn a_read_answer_cut_at_its_cap_is_kept_as_the_answer() {
  let (address, received) = stand_in(chat("a page of table rows", "length")).await;
  let service = service_on(vec![("stand-in".into(), address)], None, None, None).await;
  let look = read(&service, NewOptions::default()).await;
  assert_eq!(look.state, "done", "{:?}", look.error);
  let answer = look.answer.unwrap();
  assert_eq!(answer.text, "a page of table rows");
  assert!(answer.truncated);
  assert_eq!(
    look.chain[0].reason.as_deref(),
    Some("the answer was cut at the 4096-token cap; the text it wrote is kept")
  );
  assert_eq!(received.lock().unwrap()[0]["max_tokens"], serde_json::json!(4096));
  let _ = std::fs::remove_dir_all(service.dir);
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
  let service = service_on(vec![("stand-in".into(), address)], None, None, None).await;
  let client = EyeClient::new(&service.base).with_token(&service.token);
  let first = client.upload(png(), "image/png").await.unwrap();
  let second = client.upload(png(), "image/png").await.unwrap();
  let look = client
    .create(
      &NewLook {
        mode: Mode::Read,
        question: "what is written?".into(),
        sources: vec![
          SourceRef::Upload {
            upload_id: first.id,
          },
          SourceRef::Upload {
            upload_id: second.id,
          },
        ],
        options: NewOptions {
          max_tokens: Some(2000),
          ..NewOptions::default()
        },
        labels: Default::default(),
        agent: None,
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
  let _ = std::fs::remove_dir_all(service.dir);
}

#[tokio::test]
async fn a_json_look_whose_answer_holds_no_document_asks_the_next_backend() {
  let service = service_with(
    vec![
      ("first", chat("The picture shows one adult.", "stop")),
      ("second", chat("[{\"index\": 0}]", "stop")),
    ],
    None,
  )
  .await;
  let look = see(&service, json_format()).await;
  assert_eq!(look.state, "done", "{:?}", look.error);
  assert_eq!(look.chain[0].reason.as_deref(), Some("the answer holds no JSON document"));
  assert_eq!(look.answer.unwrap().text, "[{\"index\": 0}]");
  let _ = std::fs::remove_dir_all(service.dir);
}

#[tokio::test]
async fn the_openrouter_rung_asks_with_its_reasoning_off() {
  let service = service_with(Vec::new(), Some(chat("One adult is shown.", "stop"))).await;
  let look = see(&service, NewOptions::default()).await;
  assert_eq!(look.state, "done", "{:?}", look.error);
  assert_eq!(look.backend.as_ref().unwrap().name, "openrouter");
  let received = service.openrouter.as_ref().unwrap().lock().unwrap().clone();
  assert_eq!(received[0]["reasoning"], serde_json::json!({"enabled": false}));
  let _ = std::fs::remove_dir_all(service.dir);
}

#[tokio::test]
async fn a_look_that_did_not_ask_for_the_hand_off_fails_with_every_rung_s_reason() {
  let service = service_with(vec![("first", chat("", "stop"))], None).await;
  let look = see(&service, NewOptions::default()).await;
  assert_eq!(look.state, "failed");
  assert_eq!(
    look.error.as_deref(),
    Some(
      "every backend of the chain failed: local first failed: the engine answered no words; caller skipped: the \
       look did not ask for the caller's hand-off"
    )
  );
  assert!(look.answer.is_none());
  let _ = std::fs::remove_dir_all(service.dir);
}

#[tokio::test]
async fn a_look_that_asks_for_the_hand_off_ends_on_the_caller() {
  let service = service_with(vec![("first", chat("", "stop"))], None).await;
  let options = NewOptions {
    hand_off: Some(true),
    ..NewOptions::default()
  };
  let look = see(&service, options).await;
  assert_eq!(look.state, "done", "{:?}", look.error);
  assert_eq!(look.backend.as_ref().unwrap().name, "caller");
  assert_eq!(look.chain.last().unwrap().state, "handed-off");
  let _ = std::fs::remove_dir_all(service.dir);
}

/// A service over one stand-in node answering `node_says` and a stand-in OpenRouter, with what the node is
/// sent kept.
async fn node_and_openrouter(node_says: Reply) -> (Service, Received) {
  let (address, received) = stand_in(node_says).await;
  let openrouter = Some(chat("from openrouter", "stop"));
  (service_on(vec![("first".into(), address)], openrouter, None, None).await, received)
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
  let (service, node) = node_and_openrouter(chat("", "stop")).await;
  let look = see(&service, NewOptions::default()).await;
  assert_eq!(rungs(&look), [("local", "failed"), ("openrouter", "answered")]);
  assert_eq!(node.lock().unwrap().len(), 1);
  assert_eq!(asked_of_openrouter(&service)[0]["model"], "qwen/qwen3.7-flash");
  let _ = std::fs::remove_dir_all(service.dir);
}

#[tokio::test]
async fn a_look_naming_openrouter_asks_no_local_node() {
  let (service, node) = node_and_openrouter(counting()).await;
  let look = see(&service, on_backend("openrouter")).await;
  assert_eq!(look.state, "done", "{:?}", look.error);
  assert_eq!(rungs(&look), [("openrouter", "answered")]);
  assert_eq!(look.options.backend.as_deref(), Some("openrouter"));
  assert!(node.lock().unwrap().is_empty());
  assert_eq!(asked_of_openrouter(&service)[0]["model"], "qwen/qwen3.7-flash");
  let _ = std::fs::remove_dir_all(service.dir);
}

#[tokio::test]
async fn a_look_naming_a_model_alone_asks_openrouter_for_it() {
  let (service, node) = node_and_openrouter(counting()).await;
  let options = NewOptions {
    model: Some("qwen/qwen4-35b-a3b".into()),
    ..NewOptions::default()
  };
  let look = see(&service, options).await;
  assert_eq!(look.state, "done", "{:?}", look.error);
  assert!(node.lock().unwrap().is_empty());
  assert_eq!(asked_of_openrouter(&service)[0]["model"], "qwen/qwen4-35b-a3b");
  assert_eq!(look.backend.as_ref().unwrap().model.as_deref(), Some("qwen/qwen4-35b-a3b"));
  assert_eq!(look.chain[0].model.as_deref(), Some("qwen/qwen4-35b-a3b"));
  let _ = std::fs::remove_dir_all(service.dir);
}

#[tokio::test]
async fn a_look_naming_local_does_not_fall_through_to_openrouter() {
  let (service, node) = node_and_openrouter(chat("", "stop")).await;
  let look = see(&service, on_backend("local")).await;
  assert_eq!(look.state, "failed");
  assert_eq!(rungs(&look), [("local", "failed"), ("caller", "skipped")]);
  assert_eq!(node.lock().unwrap().len(), 1);
  assert!(asked_of_openrouter(&service).is_empty());
  let _ = std::fs::remove_dir_all(service.dir);
}

#[tokio::test]
async fn a_look_naming_a_backend_the_settings_do_not_offer_says_why_it_was_skipped() {
  let (address, node) = stand_in(counting()).await;
  let off = service_on(vec![("first".into(), address)], None, None, None).await;
  let look = see(&off, on_backend("openrouter")).await;
  assert_eq!(look.state, "failed");
  assert_eq!(rungs(&look), [("openrouter", "skipped"), ("caller", "skipped")]);
  assert_eq!(
    look.chain[0].reason.as_deref(),
    Some("OpenRouter is switched off in the settings (hosted.openrouter.enabled)")
  );
  assert!(node.lock().unwrap().is_empty());
  let _ = std::fs::remove_dir_all(off.dir);

  let nodeless = service_with(Vec::new(), Some(chat("from openrouter", "stop"))).await;
  let look = see(&nodeless, on_backend("local")).await;
  assert_eq!(look.state, "failed");
  assert_eq!(rungs(&look), [("local", "skipped"), ("caller", "skipped")]);
  assert_eq!(look.chain[0].reason.as_deref(), Some("no local node is named in the settings"));
  assert!(asked_of_openrouter(&nodeless).is_empty());
  let _ = std::fs::remove_dir_all(nodeless.dir);
}

#[tokio::test]
async fn a_multi_page_read_asks_the_named_model_for_every_page() {
  let (service, node) = node_and_openrouter(counting()).await;
  let client = EyeClient::new(&service.base).with_token(&service.token);
  let first = client.upload(png(), "image/png").await.unwrap();
  let second = client.upload(png(), "image/png").await.unwrap();
  let look = client
    .create(
      &NewLook {
        mode: Mode::Read,
        question: "what is written?".into(),
        sources: vec![
          SourceRef::Upload {
            upload_id: first.id,
          },
          SourceRef::Upload {
            upload_id: second.id,
          },
        ],
        options: NewOptions {
          model: Some("qwen/qwen4-35b-a3b".into()),
          ..NewOptions::default()
        },
        labels: Default::default(),
        agent: None,
      },
      30_000,
    )
    .await
    .unwrap();
  assert_eq!(look.state, "done", "{:?}", look.error);
  assert_eq!(look.pages.unwrap().len(), 2);
  assert!(node.lock().unwrap().is_empty());
  let asked = asked_of_openrouter(&service);
  assert_eq!(asked.len(), 2);
  assert!(asked.iter().all(|body| body["model"] == "qwen/qwen4-35b-a3b"), "{asked:?}");
  let _ = std::fs::remove_dir_all(service.dir);
}

#[tokio::test]
async fn a_busy_node_is_passed_over_for_a_free_one() {
  // The first node holds every request, so a look sent while it reads one must go to the second.
  let (first, _held_received, mut held, gates) = stand_in_held(chat("one", "stop")).await;
  let (second, _) = stand_in(chat("two", "stop")).await;
  let service =
    service_on(vec![("first".into(), first), ("second".into(), second)], None, None, None).await;
  let client = EyeClient::new(&service.base).with_token(&service.token);
  let upload = client.upload(png(), "image/png").await.unwrap();
  // The first look takes the first node, which holds it.
  let _held_look = client
    .create(
      &NewLook {
        mode: Mode::See,
        question: "who is shown?".into(),
        sources: vec![SourceRef::Upload {
          upload_id: upload.id,
        }],
        options: NewOptions::default(),
        labels: Default::default(),
        agent: None,
      },
      0,
    )
    .await
    .unwrap();
  held.recv().await.unwrap();
  // The second look finds the first node busy and is answered by the second.
  let next = client
    .create(
      &NewLook {
        mode: Mode::See,
        question: "who is shown?".into(),
        sources: vec![SourceRef::Upload {
          upload_id: upload.id,
        }],
        options: NewOptions::default(),
        labels: Default::default(),
        agent: None,
      },
      30_000,
    )
    .await
    .unwrap();
  assert_eq!(next.state, "done", "{:?}", next.error);
  assert_eq!(next.backend.as_ref().unwrap().node.as_deref(), Some("second"));
  assert_eq!(next.answer.unwrap().text, "two");
  // Let the held look finish.
  let release = gates.lock().unwrap().remove(0);
  let _ = release.send(());
  let _ = std::fs::remove_dir_all(service.dir);
}

#[tokio::test]
async fn a_node_reading_a_look_stands_busy_in_the_modes() {
  let (first, _held_received, mut held, gates) = stand_in_held(chat("one", "stop")).await;
  let (second, _) = stand_in(chat("two", "stop")).await;
  let service =
    service_on(vec![("first".into(), first), ("second".into(), second)], None, None, None).await;
  let client = EyeClient::new(&service.base).with_token(&service.token);
  let upload = client.upload(png(), "image/png").await.unwrap();
  let _held_look = client
    .create(
      &NewLook {
        mode: Mode::See,
        question: "who is shown?".into(),
        sources: vec![SourceRef::Upload {
          upload_id: upload.id,
        }],
        options: NewOptions::default(),
        labels: Default::default(),
        agent: None,
      },
      0,
    )
    .await
    .unwrap();
  held.recv().await.unwrap();
  let modes = client.modes().await.unwrap();
  let see = modes.iter().find(|m| m.mode == "see").unwrap();
  let busy = see.chain.iter().find(|r| r.node.as_deref() == Some("first")).unwrap();
  assert_eq!(busy.state, "busy", "{:?}", busy.reason);
  let free = see.chain.iter().find(|r| r.node.as_deref() == Some("second")).unwrap();
  assert_eq!(free.state, "ready");
  let release = gates.lock().unwrap().remove(0);
  let _ = release.send(());
  let _ = std::fs::remove_dir_all(service.dir);
}

/// One call of the tool host's to `eye/see` at a picture on disk, under a session record whose labels are `labels`.
async fn tool_see(service: &Service, labels: Value) -> (Value, String) {
  tool_see_asking(service, serde_json::json!({}), labels).await
}

/// `tool_see` with the arguments of `more` named beside the path and the question.
async fn tool_see_asking(service: &Service, more: Value, labels: Value) -> (Value, String) {
  let picture = service.dir.join("picture.png");
  std::fs::write(&picture, png()).unwrap();
  let path = std::fs::canonicalize(&picture).unwrap().to_string_lossy().to_string();
  let mut arguments = serde_json::json!({"path": path, "question": "who is shown?"});
  arguments.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
  let call = serde_json::json!({
    "protocol": 1,
    "kind": "call",
    "entry": "eye/see",
    "arguments": arguments,
    "session": {"holderName": "tester", "labels": labels, "variables": {"BMO_TURN_AGENT": "tester-agent"}},
  });
  let client = EyeClient::new(&service.base).with_token(&service.token);
  // The picture stands in the service's own folder, which is the ground the call is judged by: no hand keeps
  // the machine whole, and the ground here is the one folder the call's source stands in.
  let ground = eye_server::ground::Ground::own(vec![service.dir.clone()]);
  (eye_server::tool::answer(&call, &client, Some(&ground)).await, path)
}

#[tokio::test]
async fn a_tool_call_naming_a_backend_and_a_model_asks_openrouter_for_it() {
  let (service, node) = node_and_openrouter(counting()).await;
  let more = serde_json::json!({"backend": "openrouter", "model": "qwen/qwen4-35b-a3b"});
  let (answer, _) = tool_see_asking(&service, more, serde_json::json!({"line": "shell"})).await;
  assert_eq!(answer["isError"], false, "{answer}");
  assert_eq!(answer["structuredContent"]["options"]["backend"], "openrouter");
  assert!(node.lock().unwrap().is_empty());
  assert_eq!(asked_of_openrouter(&service)[0]["model"], "qwen/qwen4-35b-a3b");
  let _ = std::fs::remove_dir_all(service.dir);
}

#[tokio::test]
async fn an_agent_s_call_no_backend_answers_is_answered_with_the_picture_and_the_question() {
  let service = service_with(vec![("first", chat("", "stop"))], None).await;
  let (answer, path) =
    tool_see(&service, serde_json::json!({"line": "chat", "reads": ["image", "pdf"]})).await;
  assert_eq!(answer["isError"], false, "{answer}");
  assert_eq!(answer["structuredContent"]["backend"]["name"], "caller");
  let text = answer["content"][0]["text"].as_str().unwrap();
  assert!(text.contains("Question: who is shown?\n"), "{text}");
  assert!(text.contains(&format!("Source: {path} (image/png)\n")), "{text}");
  assert!(text.contains("- local first failed: the engine answered no words\n"), "{text}");
  assert_eq!(
    answer["content"][1],
    serde_json::json!({
      "type": "image",
      "data": base64::engine::general_purpose::STANDARD.encode(png()),
      "mimeType": "image/png",
    })
  );
  let _ = std::fs::remove_dir_all(service.dir);
}

#[tokio::test]
async fn a_shell_s_call_no_backend_answers_is_refused_with_every_rung_s_reason() {
  let service = service_with(vec![("first", chat("", "stop"))], None).await;
  let (answer, _) = tool_see(&service, serde_json::json!({"line": "shell"})).await;
  assert_eq!(answer["isError"], true, "{answer}");
  let text = answer["content"][0]["text"].as_str().unwrap();
  assert!(
    text.contains("caller skipped: the look did not ask for the caller's hand-off"),
    "{text}"
  );
  let _ = std::fs::remove_dir_all(service.dir);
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
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let addr = listener.local_addr().unwrap();
  tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
  (format!("{addr}"), received)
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
  // A Korean question, its syllables counted out rather than written into the test.
  let korean: String = (0..6).map(|at| char::from_u32(0xac00 + at * 29).unwrap()).collect();
  for mode in [Mode::See, Mode::Read] {
    let (gate, translations) = stand_in_gate("What does the sign say?").await;
    let chats: Received = Arc::default();
    let kept = chats.clone();
    let reply: Reply = Arc::new(move |body| {
      kept.lock().unwrap().push(body.clone());
      serde_json::json!({"choices": [{"message": {"content": "an answer"}, "finish_reason": "stop"}]})
    });
    let (address, _) = stand_in(reply).await;
    let service = service_on(vec![("stand-in".to_string(), address)], None, None, Some(gate)).await;
    let client = EyeClient::new(&service.base).with_token(&service.token);
    let upload = client.upload(png(), "image/png").await.unwrap();
    let look = client
      .create(
        &NewLook {
          mode,
          question: korean.clone(),
          sources: vec![SourceRef::Upload {
            upload_id: upload.id,
          }],
          options: NewOptions::default(),
          labels: Default::default(),
          agent: None,
        },
        30_000,
      )
      .await
      .unwrap();

    assert_eq!(look.state, "done", "{:?}", look.error);
    assert_eq!(look.question, korean, "the look keeps the question as the caller wrote it");
    assert_eq!(asked_text(&chats), "What does the sign say?\n\nAnswer in Korean.");
    let asked = translations.lock().unwrap()[0].clone();
    assert_eq!(asked["language"], "en");
    assert_eq!(asked["originals"][0], korean.as_str());
    let _ = std::fs::remove_dir_all(&service.dir);
  }
}

#[tokio::test]
async fn a_question_goes_as_written_where_no_gate_answers() {
  let korean: String = (0..4).map(|at| char::from_u32(0xac00 + at * 31).unwrap()).collect();
  let unused = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
  let silent = unused.local_addr().unwrap().to_string();
  drop(unused);
  let chats: Received = Arc::default();
  let kept = chats.clone();
  let reply: Reply = Arc::new(move |body| {
    kept.lock().unwrap().push(body.clone());
    serde_json::json!({"choices": [{"message": {"content": "an answer"}, "finish_reason": "stop"}]})
  });
  let (address, _) = stand_in(reply).await;
  let service = service_on(vec![("stand-in".to_string(), address)], None, None, Some(silent)).await;
  let client = EyeClient::new(&service.base).with_token(&service.token);
  let upload = client.upload(png(), "image/png").await.unwrap();
  let look = client
    .create(
      &NewLook {
        mode: Mode::See,
        question: korean.clone(),
        sources: vec![SourceRef::Upload {
          upload_id: upload.id,
        }],
        options: NewOptions::default(),
        labels: Default::default(),
        agent: None,
      },
      30_000,
    )
    .await
    .unwrap();

  assert_eq!(look.state, "done", "{:?}", look.error);
  assert_eq!(asked_text(&chats), format!("{korean}\n\nAnswer in Korean."));
  let _ = std::fs::remove_dir_all(&service.dir);
}

#[test]
fn a_starting_server_closes_the_looks_a_stopped_one_left_open() {
  let dir = std::env::temp_dir().join(format!("bmo-eye-test-{}-left-open", std::process::id()));
  let _ = std::fs::remove_dir_all(&dir);
  let store = Store::open(&dir).unwrap();
  let look = || NewLook {
    mode: Mode::See,
    question: "who is shown?".into(),
    sources: vec![],
    options: NewOptions::default(),
    labels: Default::default(),
    agent: None,
  };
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
  let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_store_made_before_a_look_kept_its_subject_gains_the_column_and_keeps_its_looks() {
  let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
    .join(format!("bmo-eye-old-store-{}", std::process::id()));
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  rusqlite::Connection::open(dir.join("eye.db"))
    .unwrap()
    .execute_batch(
      "create table looks (
         id integer primary key autoincrement, mode text not null, state text not null,
         question text not null, sources text not null, options text not null,
         backend text, chain text not null, answer text, speech text, frames text, pages text,
         usage text not null, error text, labels text not null,
         created_at integer not null, started_at integer, ended_at integer);
       insert into looks (mode, state, question, sources, options, chain, usage, labels, created_at)
       values ('see', 'done', 'what?', '[]', '{}', '[]', '{}', '{}', 1);",
    )
    .unwrap();
  let store = Store::open(&dir).unwrap();
  assert_eq!(store.look(1).unwrap().subject, None);
  let _ = Store::open(&dir).unwrap();
  let _ = std::fs::remove_dir_all(&dir);
}

const KEYS: [(&str, &str); 4] = [
  ("key-agency", "agency"),
  ("key-paint", "paint"),
  ("key-other", "agent-a"),
  ("key-eye", "eye"),
];

/// A service whose data root names the account service at `address` and holds the unit's key, its relations
/// declared there as the unit declares them.
async fn judging(address: &str) -> (String, String) {
  static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
  let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
  let base = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
    .join(format!("bmo-eye-admission-{}-{n}", std::process::id()));
  let _ = std::fs::remove_dir_all(&base);
  let dir = base.join("eye");
  std::fs::create_dir_all(&dir).unwrap();
  std::fs::create_dir_all(base.join("env/identity")).unwrap();
  std::fs::write(base.join("env/identity/eye.token"), "key-eye\n").unwrap();
  std::fs::write(base.join("env/web.env"), format!("WEB_ADDRESS={address}\nWEB_TOKEN=account-token\n"))
    .unwrap();
  let settings = settings_at(&dir);
  let account = Account::of(&settings).unwrap().expect("an account service is named");
  account.declare_in_background();
  let token = "test-token".to_string();
  let router = app(App {
    store: Store::open(&dir).unwrap(),
    token: Arc::new(token.clone()),
    pool: Arc::new(eye_server::pool::NodePool::new(eye_server::chain::local_rungs(&settings))),
    settings: Arc::new(settings),
    account: Some(account),
  });
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = format!("http://{}", listener.local_addr().unwrap());
  tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
  (address, token)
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
    assert!(line.object.starts_with("eye/"), "{} is outside the namespace", line.object);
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
      subject.starts_with("service:") || ["public:anyone", "user:*", "system:root"].contains(&subject),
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
  let account = crate::account::Account::stand(&KEYS).await;
  let (base, token) = judging(&account.address).await;
  let declared = account.declaration().await;

  assert_eq!(declared.key, "key-eye");
  let own: Vec<Value> = designed()
    .unwrap()
    .into_iter()
    .map(|line| serde_json::json!({ "subject": line.subject, "relation": line.relation, "object": line.object, "why": line.why }))
    .collect();
  assert_eq!(declared.lines, own);

  for key in ["key-agency", "key-paint"] {
    assert_eq!(asked(&base, Method::GET, "/looks", Some(key)).await.0, 200, "{key}");
    for path in ["/health", "/modes", "/events"] {
      assert_eq!(asked(&base, Method::GET, path, Some(key)).await.0, 403, "{key} {path}");
    }
  }
  let (status, upload) = asked(&base, Method::POST, "/uploads", Some("key-paint")).await;
  assert_eq!(status, 201, "{upload}");
  let kept = format!("/uploads/{}", upload["id"]);
  let content = format!("{kept}/content");
  assert_eq!(asked(&base, Method::GET, &content, Some("key-paint")).await.0, 200);
  assert_eq!(asked(&base, Method::DELETE, &kept, Some("key-paint")).await.0, 204);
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
  let absent = tokio::net::TcpSocket::new_v4().unwrap();
  absent.bind("127.0.0.1:0".parse().unwrap()).unwrap();
  let (base, token) = judging(&format!("http://{}", absent.local_addr().unwrap())).await;

  let (status, said) = asked(&base, reqwest::Method::GET, "/looks", Some("key-agency")).await;
  assert_eq!((status, said["code"].as_str()), (503, Some("unchecked")));
  assert_eq!(asked(&base, reqwest::Method::GET, "/looks", Some(&token)).await.0, 200);

  let (standalone, _, _) = service().await;
  assert_eq!(asked(&standalone, reqwest::Method::GET, "/looks", Some("key-agency")).await.0, 401);
}

#[tokio::test]
async fn the_units_refused_key_is_left_off_once_and_no_other_answer_is_asked_again() {
  let account = crate::account::Account::stand(&KEYS).await;
  let (base, _) = judging(&account.address).await;
  account.declaration().await;
  let keyed = crate::account::Check {
    key: "key-agency".to_owned(),
    asker: Some("key-eye".to_owned()),
  };
  let plain = crate::account::Check {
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
