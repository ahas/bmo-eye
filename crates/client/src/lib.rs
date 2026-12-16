//! The vision unit's types and client, as `docs/api.md` states them.
//!
//! One shape serves every mode and every backend: a look is a question put to a source set, and its answer
//! records which backend of the chain answered and what every rung before it did.

use std::sync::atomic::{AtomicBool, Ordering};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// One mode's name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
  See,
  Watch,
  Read,
}

impl Mode {
  pub fn as_str(self) -> &'static str {
    match self {
      Mode::See => "see",
      Mode::Watch => "watch",
      Mode::Read => "read",
    }
  }

  pub fn parse(word: &str) -> Option<Mode> {
    match word {
      "see" => Some(Mode::See),
      "watch" => Some(Mode::Watch),
      "read" => Some(Mode::Read),
      _ => None,
    }
  }

  /// How many sources one look of this mode takes at most (`docs/api.md`, 「Modes」 and 「Limits」).
  pub fn source_ceiling(self) -> usize {
    match self {
      Mode::Watch => 1,
      Mode::See | Mode::Read => 16,
    }
  }
}

/// A look's place in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum State {
  Queued,
  Running,
  Done,
  Failed,
  Stopped,
}

impl State {
  pub fn as_str(self) -> &'static str {
    match self {
      State::Queued => "queued",
      State::Running => "running",
      State::Done => "done",
      State::Failed => "failed",
      State::Stopped => "stopped",
    }
  }
}

/// How a source is named: bytes the caller sent here, an address, or a path on this machine.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "lowercase", rename_all_fields = "camelCase")]
pub enum SourceRef {
  Upload {
    /// Also read as `upload_id`, the name some callers send.
    #[serde(alias = "upload_id")]
    upload_id: i64,
  },
  Url {
    url: String,
  },
  Path {
    path: String,
  },
}

/// A source as the look read it.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Source {
  pub kind: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub upload_id: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub url: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub path: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub media_type: Option<String>,
  pub bytes: i64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub width: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub height: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub duration_ms: Option<i64>,
}

/// The mode's own options, with the defaults filled in.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Options {
  pub format: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub detail: Option<String>,
  pub fps: f64,
  pub max_frames: i64,
  pub start_s: f64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub end_s: Option<f64>,
  pub speech: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub pages: Option<Vec<i64>>,
  pub language: String,
  pub tables: bool,
  /// The longest answer a `read` look's backend may write, in tokens (`docs/api.md`, 「Modes」).
  #[serde(default = "default_max_tokens")]
  pub max_tokens: i64,
  /// Whether the caller's own model takes the sources where no backend of the server answers: a caller with
  /// no model of its own leaves it false, and its look fails rather than ends handed off.
  #[serde(default)]
  pub hand_off: bool,
  /// The one backend the look asks, `vision` or `openrouter`; unset, the settings' chain is walked.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub backend: Option<String>,
  /// The OpenRouter model the look asks; named alone, it asks OpenRouter.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub model: Option<String>,
}

/// The longest answer a `read` look writes where it asks for none: enough for a dense page's table or list.
fn default_max_tokens() -> i64 {
  4096
}

impl Default for Options {
  fn default() -> Self {
    Options {
      format: "text".into(),
      detail: Some("high".into()),
      fps: 1.0,
      max_frames: 12,
      start_s: 0.0,
      end_s: None,
      speech: true,
      pages: None,
      language: "ko".into(),
      tables: true,
      max_tokens: default_max_tokens(),
      hand_off: false,
      backend: None,
      model: None,
    }
  }
}

/// A backend of a chain, as the look names it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BackendRef {
  pub name: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub node: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub model: Option<String>,
}

/// One rung of the chain a look walked.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChainEntry {
  pub backend: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub node: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub model: Option<String>,
  pub state: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub reason: Option<String>,
  pub ms: i64,
}

/// The answer, whole or cut at the backend's token cap.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Answer {
  pub text: String,
  pub format: String,
  /// Whether the backend ended its answer at its token cap, so `text` is the part it wrote.
  #[serde(default)]
  pub truncated: bool,
}

/// What was said in a video, as the speech model read it.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Speech {
  pub text: String,
  pub language: String,
  pub model: String,
  pub ms: i64,
}

/// What was taken from a video.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Frames {
  pub count: i64,
  pub fps: f64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub tokens_per_frame: Option<i64>,
}

/// One page of a document as `read` answered it.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Page {
  pub page: i64,
  pub text: String,
  /// Whether the page's answer reached the backend's token cap, so `text` is the part it wrote.
  #[serde(default)]
  pub truncated: bool,
}

/// What the answer cost.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub prompt_tokens: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub output_tokens: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub first_token_ms: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub total_ms: Option<i64>,
}

/// One look.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Look {
  pub id: i64,
  pub mode: String,
  pub state: String,
  pub question: String,
  pub sources: Vec<Source>,
  pub options: Options,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub backend: Option<BackendRef>,
  pub chain: Vec<ChainEntry>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub answer: Option<Answer>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub speech: Option<Speech>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub frames: Option<Frames>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub pages: Option<Vec<Page>>,
  pub usage: Usage,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub error: Option<String>,
  pub labels: std::collections::BTreeMap<String, String>,
  /// The relation subject (`user:<account>` or `unit:<unit>`) the receiver answered the look's folders for,
  /// where a source of it is a path.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub subject: Option<String>,
  pub created_at: i64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub started_at: Option<i64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub ended_at: Option<i64>,
}

/// A page of looks.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct LookPage {
  pub items: Vec<Look>,
  pub more: bool,
}

/// The options a look taken in asks: only the names the caller gave stand, an unset name runs with
/// its default, and the create route refuses a name the mode holds none of and a value outside the
/// shape the modes' table states (`docs/api.md`, 「What a caller asks」 and 「Modes」).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewOptions {
  pub format: Option<String>,
  pub detail: Option<String>,
  pub fps: Option<f64>,
  pub max_frames: Option<i64>,
  pub start_s: Option<f64>,
  pub end_s: Option<f64>,
  pub speech: Option<bool>,
  pub pages: Option<Vec<i64>>,
  pub language: Option<String>,
  pub tables: Option<bool>,
  pub max_tokens: Option<i64>,
  pub hand_off: Option<bool>,
  pub backend: Option<String>,
  pub model: Option<String>,
}

impl NewOptions {
  /// The options the look will run with: every asked name as it stands, every other its default
  /// (`docs/api.md`, 「A look」's `options` row).
  pub fn filled(self) -> Options {
    let mut run = Options::default();
    if let Some(word) = self.format {
      run.format = word
    }
    if let Some(word) = self.detail {
      run.detail = Some(word)
    }
    if let Some(rate) = self.fps {
      run.fps = rate
    }
    if let Some(ceiling) = self.max_frames {
      run.max_frames = ceiling
    }
    if let Some(seconds) = self.start_s {
      run.start_s = seconds
    }
    if let Some(seconds) = self.end_s {
      run.end_s = Some(seconds)
    }
    if let Some(on) = self.speech {
      run.speech = on
    }
    if let Some(numbers) = self.pages {
      run.pages = Some(numbers)
    }
    if let Some(word) = self.language {
      run.language = word
    }
    if let Some(on) = self.tables {
      run.tables = on
    }
    if let Some(tokens) = self.max_tokens {
      run.max_tokens = tokens
    }
    if let Some(on) = self.hand_off {
      run.hand_off = on
    }
    run.backend = self.backend;
    run.model = self.model;
    run
  }

  /// Why the create route refuses these options under a mode: a name the mode holds none of, or a
  /// value outside its shape. The answer is the 400 `bad-request` sentence, or null while every
  /// asked name is the mode's own and in its shape (`docs/api.md`, 「Errors of the routes」).
  pub fn refusal_for(&self, mode: Mode) -> Option<String> {
    let word = mode.as_str();
    if self.backend.as_ref().is_some_and(|word| word != "vision" && word != "openrouter") {
      return Some("backend is vision or openrouter".into());
    }
    if let Some(id) = &self.model {
      if !is_model_id(id) {
        return Some("model is an OpenRouter model id: 1 to 200 ASCII characters with no space".into());
      }
      if self.backend.as_deref() == Some("vision") {
        return Some(
          "model names an OpenRouter model: the vision service's model is set in the settings".into(),
        );
      }
    }
    // An unset format runs with its default, which always reads.
    if self.format.as_ref().is_some_and(|text| !is_answer_format(text)) {
      return Some("format is text, markdown or json".into());
    }
    if let Some(text) = &self.detail {
      if mode != Mode::See {
        return Some(format!("{word} takes no detail option"));
      }
      if text != "low" && text != "high" {
        return Some("detail is low or high".into());
      }
    }
    if let Some(rate) = &self.fps {
      if mode != Mode::Watch {
        return Some(format!("{word} takes no fps option"));
      }
      if *rate < 0.05 || *rate > 4.0 {
        return Some("fps is 0.05 to 4".into());
      }
    }
    if let Some(ceiling) = &self.max_frames {
      if mode != Mode::Watch {
        return Some(format!("{word} takes no maxFrames option"));
      }
      if *ceiling < 1 || *ceiling > 1024 {
        return Some("maxFrames is 1 to 1024".into());
      }
    }
    // A span of the video counts seconds from its beginning, and its end comes after its start.
    if let Some(seconds) = &self.start_s {
      if mode != Mode::Watch {
        return Some(format!("{word} takes no startS option"));
      }
      if *seconds < 0.0 {
        return Some("startS and endS are seconds of a video, counted from its beginning".into());
      }
    }
    if let Some(seconds) = &self.end_s {
      if mode != Mode::Watch {
        return Some(format!("{word} takes no endS option"));
      }
      if *seconds <= self.start_s.unwrap_or(0.0) {
        return Some("startS and endS are a span of the video: its end comes after its start".into());
      }
    }
    if self.speech.is_some() && mode != Mode::Watch {
      return Some(format!("{word} takes no speech option"));
    }
    if let Some(numbers) = &self.pages {
      if mode != Mode::Read {
        return Some(format!("{word} takes no pages option"));
      }
      if numbers.iter().any(|number| *number < 1) {
        return Some("pages names page numbers, counted from 1".into());
      }
    }
    if let Some(tag) = &self.language {
      if mode != Mode::Read {
        return Some(format!("{word} takes no language option"));
      }
      if !is_language_tag(tag) {
        return Some("language is a BCP 47 language tag".into());
      }
    }
    if self.tables.is_some() && mode != Mode::Read {
      return Some(format!("{word} takes no tables option"));
    }
    if let Some(cap) = &self.max_tokens {
      if mode != Mode::Read {
        return Some(format!("{word} takes no maxTokens option"));
      }
      if *cap < 1 || *cap > 8192 {
        return Some("maxTokens is 1 to 8192".into());
      }
    }
    None
  }
}

/// Whether a word reads as one of the answer formats the modes state (`docs/api.md`, 「Modes」's option table).
fn is_answer_format(word: &str) -> bool {
  word == "text" || word == "markdown" || word == "json"
}

/// Whether a word can be an OpenRouter model id, whatever the ids OpenRouter holds today.
fn is_model_id(word: &str) -> bool {
  (1..=200).contains(&word.len()) && word.bytes().all(|byte| byte.is_ascii_graphic())
}

/// Whether a word reads as a BCP 47 language tag: a language part of two to four letters, then
/// dashed parts of one to eight letters or digits. The reading needs the tag's shape alone — no
/// registry of assigned tags stands here, and a look answers in whatever tag its caller names.
fn is_language_tag(word: &str) -> bool {
  let mut parts = word.split("-");
  let language = parts.next().unwrap_or("");
  if !(language.len() >= 2 && language.len() <= 4 && language.chars().all(|c| c.is_ascii_alphabetic())) {
    return false;
  }
  word.len() <= 64
    && parts
      .all(|held| !held.is_empty() && held.len() <= 8 && held.chars().all(|c| c.is_ascii_alphanumeric()))
}

/// A look taken in.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct NewLook {
  pub mode: Mode,
  pub question: String,
  pub sources: Vec<SourceRef>,
  #[serde(default)]
  pub options: NewOptions,
  #[serde(default)]
  pub labels: std::collections::BTreeMap<String, String>,
  /// The agent the look is made for: a source that is a path opens only beneath the folders the receiver
  /// answers for it, and a look naming none reaches no path.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub agent: Option<String>,
}

/// Bytes a caller sent here.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Upload {
  pub id: i64,
  pub media_type: String,
  pub bytes: i64,
  pub sha256: String,
  pub created_at: i64,
}

/// One rung of a mode's chain, as `GET /modes` answers it.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChainRung {
  pub name: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub node: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub model: Option<String>,
  pub state: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub reason: Option<String>,
}

/// One mode and the chain it asks.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ModeInfo {
  pub mode: String,
  pub chain: Vec<ChainRung>,
}

/// The service's health.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Health {
  pub ready: bool,
  pub reason: Option<String>,
  pub version: String,
}

/// A failure's body.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Failure {
  pub code: String,
  pub error: String,
}

/// Sends `request` under `key` where one is given, and once more under `token`, or under nothing where there is
/// none, when `callee` answers the key 401 or 403; the second answer stands, and `said` keeps the line telling
/// so to one. With no key the request goes under the token.
pub async fn send_keyed(
  request: reqwest::RequestBuilder,
  key: Option<&str>,
  token: Option<&str>,
  callee: &str,
  said: &AtomicBool,
) -> reqwest::Result<reqwest::Response> {
  let under = |request: reqwest::RequestBuilder, bearer: Option<&str>| match bearer {
    Some(bearer) => request.bearer_auth(bearer),
    None => request,
  };
  let Some(key) = key else {
    return under(request, token).send().await;
  };
  let again = request.try_clone();
  let answer = request.bearer_auth(key).send().await?;

  match again {
    Some(again) if matches!(answer.status().as_u16(), 401 | 403) => {
      if !said.swap(true, Ordering::Relaxed) {
        eprintln!("bmo-eye: {callee} refused the key; asked again under the token");
      }
      under(again, token).send().await
    }
    _ => Ok(answer),
  }
}

/// The unit's client, calling the routes `docs/api.md` states.
#[derive(Debug, Clone)]
pub struct EyeClient {
  base: String,
  http: reqwest::Client,
  token: Option<String>,
  key: Option<String>,
}

impl EyeClient {
  pub fn new(base: impl Into<String>) -> EyeClient {
    let base = base.into();
    let http = bmo_app_transport::client(&base).expect("a client with no TLS and no proxy always builds");

    EyeClient {
      base,
      http,
      token: None,
      key: None,
    }
  }

  pub fn with_token(mut self, token: impl Into<String>) -> EyeClient {
    self.token = Some(token.into());
    self
  }

  /// The key each call is made under first, the token standing where the service refuses it.
  pub fn with_key(mut self, key: impl Into<String>) -> EyeClient {
    self.key = Some(key.into());
    self
  }

  fn req(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
    self.http.request(method, format!("{}{}", self.base, path))
  }

  async fn sent(&self, request: reqwest::RequestBuilder) -> Result<reqwest::Response, String> {
    static SAID: AtomicBool = AtomicBool::new(false);

    send_keyed(request, self.key.as_deref(), self.token.as_deref(), "the vision unit", &SAID)
      .await
      .map_err(|e| e.to_string())
  }

  pub async fn health(&self) -> Result<Health, String> {
    self.call(self.req(reqwest::Method::GET, "/health")).await
  }

  pub async fn modes(&self) -> Result<Vec<ModeInfo>, String> {
    self.call(self.req(reqwest::Method::GET, "/modes")).await
  }

  pub async fn create(&self, look: &NewLook, wait_ms: i64) -> Result<Look, String> {
    self
      .call(self.req(reqwest::Method::POST, &format!("/looks?waitMs={wait_ms}")).json(look))
      .await
  }

  pub async fn look(&self, id: i64) -> Result<Look, String> {
    self.call(self.req(reqwest::Method::GET, &format!("/looks/{id}"))).await
  }

  pub async fn looks(&self, limit: i64) -> Result<LookPage, String> {
    self.call(self.req(reqwest::Method::GET, &format!("/looks?limit={limit}"))).await
  }

  pub async fn stop(&self, id: i64) -> Result<(), String> {
    let r = self.sent(self.req(reqwest::Method::DELETE, &format!("/looks/{id}"))).await?;
    if r.status().is_success() { Ok(()) } else { Err(r.text().await.unwrap_or_default()) }
  }

  pub async fn upload(&self, bytes: Vec<u8>, media_type: &str) -> Result<Upload, String> {
    self
      .call(
        self
          .req(reqwest::Method::POST, "/uploads")
          .header("content-type", media_type)
          .body(bytes),
      )
      .await
  }

  pub async fn upload_bytes(&self, id: i64) -> Result<Vec<u8>, String> {
    let r = self.sent(self.req(reqwest::Method::GET, &format!("/uploads/{id}/content"))).await?;
    if !r.status().is_success() {
      return Err(r.text().await.unwrap_or_default());
    }
    r.bytes().await.map(|b| b.to_vec()).map_err(|e| e.to_string())
  }

  async fn call<T: serde::de::DeserializeOwned>(&self, r: reqwest::RequestBuilder) -> Result<T, String> {
    let resp = self.sent(r).await?;
    let status = resp.status();
    let body = resp.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
      let why = serde_json::from_str::<Failure>(&body)
        .map(|f| format!("{}: {}", f.code, f.error))
        .unwrap_or(body);
      return Err(format!("{} {}", status.as_u16(), why));
    }
    serde_json::from_str(&body).map_err(|e| format!("the answer did not read: {e}: {body}"))
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn upload_look(field: &str) -> String {
    format!(
      r#"{{"mode": "see", "question": "what is shown?", "sources": [{{"kind": "upload", "{field}": 7}}]}}"#
    )
  }

  fn upload_id_of(body: &str) -> i64 {
    let look: NewLook = serde_json::from_str(body).unwrap();
    match look.sources.as_slice() {
      [SourceRef::Upload { upload_id }] => *upload_id,
      other => panic!("expected one upload source, read {other:?}"),
    }
  }

  #[test]
  fn an_upload_source_reads_its_documented_name() {
    assert_eq!(upload_id_of(&upload_look("uploadId")), 7);
  }

  #[test]
  fn an_upload_source_reads_upload_id_as_its_id() {
    assert_eq!(upload_id_of(&upload_look("upload_id")), 7);
  }

  #[test]
  fn an_upload_source_is_written_by_its_documented_name() {
    let written = serde_json::to_value(SourceRef::Upload { upload_id: 7 }).unwrap();
    assert_eq!(written, serde_json::json!({"kind": "upload", "uploadId": 7}));
  }

  #[test]
  fn an_options_record_from_before_the_read_cap_reads_with_the_default() {
    let stored = r#"{"format":"text","detail":"high","fps":1.0,"maxFrames":12,"startS":0.0,"speech":true,"language":"ko","tables":true,"handOff":false}"#;
    let options: Options = serde_json::from_str(stored).unwrap();
    assert_eq!(options.max_tokens, default_max_tokens());
  }
}
