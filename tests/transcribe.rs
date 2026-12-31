//! What the folder route sends (`docs/transcribe.md`): every request keeps to the deployment's own engines, and
//! only the last way of a page under `--allow-hosted` leaves that mark off.

use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};

use crate::support::{Scratch, serve};

const PROBE_WORDS: &str = "TESTER 4873 PAGE";

/// Whether each request carried the mark, in the order they came.
type Marked = Arc<Mutex<Vec<bool>>>;

/// A stand-in gateway whose local model reads the probe and fails on every page, and whose hosted road, open to
/// an unmarked question alone, reads it.
async fn failing_on_pages() -> (String, Marked) {
  let marked: Marked = Arc::default();
  let kept = marked.clone();
  let chat = post(move |headers: HeaderMap, Json(body): Json<Value>| {
    let own = headers.contains_key("x-bmo-own-engine");
    kept.lock().unwrap().push(own);
    let probe = body.to_string().contains("Read the words printed on this picture");
    async move {
      let words = match (probe, own) {
        (true, _) => PROBE_WORDS,
        (false, false) => "The page's own words.",
        (false, true) => {
          let refusal = json!({"error": {"message": "the local model fell over", "code": "no-answer"}});
          return (StatusCode::BAD_GATEWAY, Json(refusal)).into_response();
        }
      };
      let choice = json!({"message": {"content": words}, "finish_reason": "stop"});
      Json(json!({"model": "stand-in-model", "choices": [choice]})).into_response()
    }
  });
  let kept = marked.clone();
  let standing = get(move |headers: HeaderMap| {
    kept.lock().unwrap().push(headers.contains_key("x-bmo-own-engine"));
    async { Json(json!({"provider": "registered", "model": "stand-in-model"})) }
  });
  let router = Router::new()
    .route("/v1/chat/completions", chat)
    .route("/v1/models/agent:picture-reader", standing);
  (serve(router).await, marked)
}

// Asks as a run does: the check before the first page, then one page every way it may be asked, in turn.
const DRIVER: &str = r#"
import json, sys, tempfile
from pathlib import Path
# What is sent is under test, not the picture: no imaging library is needed.
sys.modules["PIL"] = None
from transcribing import engine
from transcribing.engine import BackendPool, ReadError, ask_engine, check_engines, load_backends

def probe_picture(work):
    path = work / "probe.png"
    path.write_bytes(b"probe")
    return path

engine.make_probe_picture = probe_picture

backends, _ = load_backends(sys.argv[1], sys.argv[2] == "hosted")
backends, _ = check_engines(backends, 60)
pool, read = BackendPool(backends), []
with tempfile.NamedTemporaryFile(suffix=".png") as page:
    Path(page.name).write_bytes(b"page")
    for kind in [backend.kind for backend in backends]:
        try:
            read.append(ask_engine(pool, [Path(page.name)], "Transcribe.", 64, 60, kind)["text"])
        except ReadError as refused:
            read.append(f"failed: {refused}")
print(json.dumps(read))
"#;

/// What the script's engine made of one page, the hosted way allowed or not.
async fn read_page(gateway: &str, allowed: &'static str) -> Vec<String> {
  let dir = Scratch::new("transcribe");
  let key = dir.join("gateway.key");
  std::fs::write(&key, "test-key").unwrap();
  let settings = dir.join("settings.toml");
  std::fs::write(&settings, format!("[gateway]\naddress = {gateway:?}\nkey_file = {key:?}\n")).unwrap();
  let ran = tokio::task::spawn_blocking(move || {
    Command::new("python3")
      .args(["-c", DRIVER])
      .arg(settings)
      .arg(allowed)
      .env("PYTHONPATH", Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts"))
      .env("PYTHONDONTWRITEBYTECODE", "1")
      .output()
      .unwrap()
  })
  .await
  .unwrap();
  assert!(ran.status.success(), "{}", String::from_utf8_lossy(&ran.stderr));
  serde_json::from_slice(&ran.stdout).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_the_local_model_fails_on_fails_and_every_request_is_marked() {
  let (gateway, marked) = failing_on_pages().await;

  let read = read_page(&gateway, "kept").await;

  assert_eq!(read.len(), 1, "{read:?}");
  assert!(read[0].contains("the local model fell over"), "{read:?}");
  assert_eq!(*marked.lock().unwrap(), [true, true, true], "standing, probe, page");
}

#[tokio::test(flavor = "multi_thread")]
async fn under_allow_hosted_the_last_way_alone_leaves_the_mark_off() {
  let (gateway, marked) = failing_on_pages().await;

  let read = read_page(&gateway, "hosted").await;

  assert_eq!(read.last().map(String::as_str), Some("The page's own words."), "{read:?}");
  assert_eq!(*marked.lock().unwrap(), [true, true, true, false], "standing, probe, page, hosted page");
}

const CONVERT: &str = r#"
import os, sys
from pathlib import Path
sys.modules["PIL"] = None
from transcribing.scan import convert_office

work = Path(sys.argv[1])
(work / "letter.docx").write_bytes(b"letter")
# A PATH holding no soffice.
os.environ["PATH"] = str(work)
print(convert_office(work / "letter.docx", work / "letter.pdf", work))
"#;

#[test]
fn an_office_document_without_libreoffice_names_the_packages_that_bring_it() {
  let dir = Scratch::new("transcribe-no-soffice");
  let ran = Command::new("python3")
    .args(["-c", CONVERT])
    .arg(&*dir)
    .env("PYTHONPATH", Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts"))
    .env("PYTHONDONTWRITEBYTECODE", "1")
    .output()
    .unwrap();

  assert!(ran.status.success(), "{}", String::from_utf8_lossy(&ran.stderr));
  let said = String::from_utf8_lossy(&ran.stdout);
  assert!(said.contains("libreoffice-writer"), "{said}");
}
