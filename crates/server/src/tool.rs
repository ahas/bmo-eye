//! One call of the tool host's, answered with the look it makes (`docs/plan.md`, 「The tool」): the look the call
//! asks for, whether it asks for the caller's hand-off, and the tool result the look ends in (`docs/api.md`,
//! 「Handing the input to the caller」).

use base64::Engine as _;
use bmo_eye_client::{EyeClient, Look, Mode, NewLook, NewOptions, Source, SourceRef};
use serde_json::{Value, json};

use crate::chain::rung_reasons;
use crate::config::Settings;
use crate::ground::{Ground, HOST_NAMESPACE, agent_of};

/// The longest the create route holds a look's answer open (`docs/api.md`, 「Limits」); the call reads the look
/// again past it.
const HOLD_MS: i64 = 600_000;

/// How long the call waits between two reads of a look the hold did not see end.
const POLL: std::time::Duration = std::time::Duration::from_millis(500);

/// The media types a model's API takes as a picture.
const PICTURE_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];

/// The largest picture an answer carries: one whose base64 fits in the 5 MB a model's API takes for one picture.
const PICTURE_CEILING: u64 = 5 * 1024 * 1024 / 4 * 3;

/// Said beside an answer whose video's speech could not be transcribed.
pub const SPEECH_FAILED: &str =
  "The speech of this video could not be transcribed, so the answer was written from its picture alone.";

/// Whether a source word is an address the server fetches — an `https` or `http` address, or a video page —
/// rather than a path on this machine. A word that is an address opens no folder, so a call naming only
/// addresses is answered with no ground of the caller's and asks the receiver nothing.
pub fn is_address(word: &str) -> bool {
  word.starts_with("https://")
    || word.starts_with("http://")
    || word.contains("youtube.com")
    || word.contains("youtu.be")
}

/// The ground a command's sources are judged against: the folders the receiver answers for the hand this
/// command is run by, read only where a source is a path on this machine. A command naming only addresses opens
/// no folder and is answered with no ground, asking the receiver nothing.
pub async fn ground_for(words: &[String], settings: &Settings) -> Result<Option<Ground>, String> {
  if words.iter().any(|word| !is_address(word)) {
    Ok(Some(Ground::of(None, settings).await?))
  } else {
    Ok(None)
  }
}

/// The ground a tool call's source is judged against: the folders the receiver answers for the hand the call
/// comes from, read only where the call names a path on this machine. A call naming only an address opens no
/// folder and is answered with no ground, asking the receiver nothing.
pub async fn ground_of_call(call: &Value, settings: &Settings) -> Result<Option<Ground>, String> {
  let names_a_path = call["arguments"]["path"].as_str().is_some_and(|word| !is_address(word));

  if names_a_path {
    Ok(Some(Ground::hosted(call.get("session"), settings).await?))
  } else {
    Ok(None)
  }
}

/// The client the hosted tool calls its own service with: under the agency's key first where the data root
/// holds one, the unit's token standing where that key is refused.
pub fn client_of_call(settings: &Settings, token: String) -> EyeClient {
  let client = EyeClient::new(format!("http://{}", settings.listen)).with_token(token);

  match settings.identity_key(HOST_NAMESPACE) {
    Some(key) => client.with_key(key),
    None => client,
  }
}

/// A source as a word names it: an address where it is one, else a path on this machine, made absolute and
/// judged by the ground of the hand that named it (`docs/api.md`, 「What a caller asks」). A path beyond that
/// ground is refused before any look is made, in the one sentence that says nothing of the file. A call that
/// names no path is handed no ground; a path word met with no ground is refused as no file to look at.
pub fn source_ref(ground: Option<&Ground>, word: &str) -> Result<SourceRef, String> {
  if is_address(word) {
    return Ok(SourceRef::Url { url: word.into() });
  }

  let Some(ground) = ground else {
    return Err(format!("the source {} is no file to look at", word));
  };

  Ok(SourceRef::Path {
    path: ground.resolved(word)?,
  })
}

/// The question a mode asks where its caller asks none, in English as every question a model reads
/// (`docs/modes.md`); its answer is English, and a document's transcription stands in its own language.
pub fn default_question(mode: Mode) -> &'static str {
  match mode {
    Mode::See => "Describe what this picture shows.",
    Mode::Read => "Transcribe the text of this document from top to bottom, exactly as it stands.",
    Mode::Watch => "Say what this video shows and what it reports.",
  }
}

/// A look's answer as text: the answer, else its pages one after another, else nothing.
pub fn answer_text(look: &Look) -> String {
  match (&look.answer, &look.pages) {
    (Some(a), _) => a.text.clone(),
    (None, Some(pages)) => pages.iter().map(|p| p.text.clone()).collect::<Vec<_>>().join("\n\n"),
    _ => String::new(),
  }
}

/// Whether a call of `mode` under this session record asks for the hand-off: the record's `reads` label —
/// the media the run's model reads natively, as its issuer judged them from the road the run goes out on —
/// naming the media the mode's material arrives in. A record with no label is a run that reads no media, and
/// no harness reads a video in a tool's answer, so `watch` never asks.
pub fn asks_hand_off(mode: Mode, session: &Value) -> bool {
  let reads = |kind: &str| {
    session["labels"]["reads"]
      .as_array()
      .is_some_and(|media| media.iter().any(|one| one.as_str() == Some(kind)))
  };

  match mode {
    Mode::See => reads("image"),
    Mode::Read => reads("image") || reads("pdf"),
    Mode::Watch => false,
  }
}

/// The tool result of one call, as the tool host hands it: the entry, its arguments and the session record.
/// Whom the call comes from is read before its source is named to the service, and only where the call names a
/// path on this machine, so a call reaching for a file of somebody else's is refused without a look being made,
/// a call whose ground cannot be read is refused too rather than let reach every path, and a call naming only
/// an address is answered with no ground of the caller's.
pub async fn answer(call: &Value, client: &EyeClient, ground: Option<&Ground>) -> Value {
  let look = match asked(ground, call) {
    Ok(new) => new,
    Err(why) => return refusal(&why),
  };
  match ended(client, &look).await {
    Ok(look) => ended_answer(ground, &look),
    Err(why) => refusal(&format!("the service: {why}")),
  }
}

/// A refusal a model reads: the tool host's answer, not a crash (`docs/plan.md`).
pub fn refusal(why: &str) -> Value {
  json!({
    "content": [{"type": "text", "text": format!("bmo-eye: {why}")}],
    "isError": true,
  })
}

/// The look a call asks for, or why the call asks for none.
fn asked(ground: Option<&Ground>, call: &Value) -> Result<NewLook, String> {
  let kind = call["kind"].as_str().unwrap_or_default();
  if kind != "call" {
    return Err(format!("this tool answers a call alone, not {kind}"));
  }
  let entry = call["entry"].as_str().unwrap_or_default();
  let Some(mode) = entry.strip_prefix("eye/").and_then(Mode::parse) else {
    return Err(format!("{entry}: no such entry of this tool"));
  };
  let args = &call["arguments"];
  let Some(path) = args["path"].as_str() else {
    return Err("the call names no path".into());
  };
  Ok(NewLook {
    mode,
    question: args["question"].as_str().unwrap_or(default_question(mode)).to_string(),
    sources: vec![source_ref(ground, path)?],
    options: asked_options(mode, args, &call["session"]),
    labels: Default::default(),
    agent: agent_of(call.get("session")),
  })
}

/// The options an entry asks: only the names its mode holds, handed on where the call's arguments
/// give them, the rest left unset so the run fills their defaults (`docs/api.md`, 「Modes」).
fn asked_options(mode: Mode, args: &Value, session: &Value) -> NewOptions {
  let every_mode = NewOptions {
    hand_off: Some(asks_hand_off(mode, session)),
    backend: args["backend"].as_str().map(str::to_string),
    model: args["model"].as_str().map(str::to_string),
    ..NewOptions::default()
  };
  match mode {
    Mode::Watch => NewOptions {
      fps: args["fps"].as_f64(),
      max_frames: args["maxFrames"].as_i64(),
      speech: args["speech"].as_bool(),
      ..every_mode
    },
    Mode::Read => NewOptions {
      pages: args["pages"]
        .as_str()
        .map(|p| p.split(',').filter_map(|w| w.trim().parse::<i64>().ok()).collect()),
      max_tokens: args["maxTokens"].as_i64(),
      ..every_mode
    },
    Mode::See => every_mode,
  }
}

/// The look created and read until it has ended: the entry is unbounded, so the call waits however long it runs.
async fn ended(client: &EyeClient, new: &NewLook) -> Result<Look, String> {
  let mut look = client.create(new, HOLD_MS).await.map_err(|e| e.to_string())?;
  while look.is_open() {
    tokio::time::sleep(POLL).await;
    look = client.look(look.id).await.map_err(|e| e.to_string())?;
  }
  Ok(look)
}

/// The tool result an ended look answers: its answer, the material where it was handed off, or why it failed.
fn ended_answer(ground: Option<&Ground>, look: &Look) -> Value {
  if look.state != "done" {
    let why = look.error.clone().unwrap_or_else(|| look.state.clone());
    return refusal(&format!("the look ended {}: {why}", look.state));
  }
  let content = if look.backend.as_ref().is_some_and(|b| b.name == "caller") {
    material(ground, look)
  } else {
    let mut pieces = vec![json!({"type": "text", "text": answer_text(look)})];
    if look.speech_failed {
      pieces.push(json!({"type": "text", "text": SPEECH_FAILED}));
    }
    pieces
  };
  json!({"content": content, "isError": false, "structuredContent": look})
}

/// A handed-off look's material, as the agent opens it: the question, each source by its path or address,
/// every rung's reason, and each picture small enough to send as an image piece.
fn material(ground: Option<&Ground>, look: &Look) -> Vec<Value> {
  let mut text = String::from(
    "No backend of the vision unit answered this look, so it is handed to you: open the sources below \
     yourself and answer the question.\n\n",
  );
  text.push_str(&format!("Question: {}\n", look.question));
  for source in &look.sources {
    text.push_str(&format!("Source: {}\n", source_named(source)));
  }
  let tried: Vec<_> = look.chain.iter().filter(|e| e.state != "handed-off").cloned().collect();
  text.push_str("\nWhy no backend answered:\n");
  for reason in rung_reasons(&tried) {
    text.push_str(&format!("- {reason}\n"));
  }
  let mut content = vec![json!({"type": "text", "text": text})];
  content.extend(look.sources.iter().filter_map(|source| picture(ground, source)));
  content
}

/// A source as the agent reaches it: a path on this machine with its media type, an address, or an upload.
fn source_named(source: &Source) -> String {
  let media = source.media_type.as_deref().unwrap_or("of an unknown type");
  match (&source.path, &source.url, source.upload_id) {
    (Some(path), _, _) => format!("{path} ({media})"),
    (_, Some(url), _) => url.clone(),
    (_, _, Some(id)) => format!("upload {id} of the vision unit ({media})"),
    _ => format!("a {} source", source.kind),
  }
}

/// A picture at a path as an image piece, where a model's API takes its type and its size. The path is one
/// this very call named and had judged against its own ground when the look was made, and it is opened again
/// by the same ground here: measured and read by no other hand. A source that is an address carries no picture
/// of this machine, and a call handed no ground opens none.
fn picture(ground: Option<&Ground>, source: &Source) -> Option<Value> {
  let media = source.media_type.as_deref()?;
  if source.kind != "path" || !PICTURE_TYPES.contains(&media) {
    return None;
  }
  let path = source.path.as_deref()?;
  let ground = ground?;
  if ground.measure(path).ok()? > PICTURE_CEILING {
    return None;
  }
  let bytes = ground.read(path).ok()?;
  Some(json!({
    "type": "image",
    "data": base64::engine::general_purpose::STANDARD.encode(bytes),
    "mimeType": media,
  }))
}
