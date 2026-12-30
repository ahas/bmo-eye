//! The chain a look walks: the agent agency keeps for reading pictures, then the caller's own model
//! (`docs/modes.md`). Each rung answers whether it takes the look, and what it answers.

use std::path::PathBuf;

use bmo_eye_client::*;

use crate::config::{Gateway, Settings, expand};
use crate::media::{Material, message};
use crate::store::Outcome;

/// The model name that asks the agent picked for reading pictures; its provider, model, thinking and
/// fallbacks are that agent's settings, kept by agency.
pub const AGENT_MODEL: &str = "agent:picture-reader";

/// The refusals of an agent that rests: nothing is set up to read pictures, which is no fault of this unit.
const RESTING: [&str; 5] = ["function-off", "unknown-agent", "agent-off", "no-road", "road-closed"];

/// One rung of a mode's chain.
#[derive(Debug, Clone, Copy)]
enum Rung {
  Agent,
  Caller,
}

/// Every mode's chain, in its order.
const CHAIN: [Rung; 2] = [Rung::Agent, Rung::Caller];

/// The agent's answer.
#[derive(Debug, Clone)]
struct Reply {
  text: String,
  /// The model that answered, where the answer names it.
  model: Option<String>,
  /// Why the answer was cut at the token cap, where it was, so the text is the part it wrote.
  cut: Option<String>,
  prompt_tokens: Option<i64>,
  output_tokens: Option<i64>,
  first_token_ms: Option<i64>,
  total_ms: i64,
}

impl Rung {
  fn name(self) -> &'static str {
    match self {
      Rung::Agent => "agent",
      Rung::Caller => "caller",
    }
  }
}

/// The key standing in `key_file`, or the path where none stands.
fn key_in(key_file: &str) -> Result<String, PathBuf> {
  let path = expand(key_file);
  match std::fs::read_to_string(&path) {
    Ok(key) if !key.trim().is_empty() => Ok(key.trim().to_string()),
    _ => Err(path),
  }
}

/// Whether this rung takes the look at all, and why not where it does not.
fn takes(
  settings: &Settings,
  rung: Rung,
  mode: Mode,
  options: &Options,
  material: &Material,
) -> Result<(), String> {
  match rung {
    Rung::Agent => {
      takes_pictures(mode, material)?;
      key_in(&settings.gateway.key_file)
        .map(drop)
        .map_err(|path| format!("no gateway key stands at {}", path.display()))
    }
    Rung::Caller => {
      if !options.hand_off {
        return Err("the look did not ask for the caller's hand-off".into());
      }
      if mode == Mode::Watch
        && let Some(seconds) = material.duration_s
        && seconds > 30.0
      {
        return Err(format!("the caller's transport carries no {seconds:.0} s video"));
      }
      Ok(())
    }
  }
}

/// Walks the chain and answers from the first rung that does. The agent's answer is waited for however long it
/// takes; a look the agent refuses or cannot answer goes to the next rung with the reason.
pub async fn walk(settings: &Settings, mode: Mode, options: &Options, material: &Material) -> Outcome {
  let mut chain: Vec<ChainEntry> = Vec::new();
  for rung in CHAIN {
    let started = std::time::Instant::now();
    let (state, reason, reply) = match takes(settings, rung, mode, options, material) {
      Err(why) => ("skipped", Some(why), None),
      Ok(()) if matches!(rung, Rung::Caller) => {
        ("handed-off", Some("the caller's own model takes this input".to_string()), None)
      }
      Ok(()) => match answer(&settings.gateway, mode, options, material)
        .await
        .and_then(|reply| shaped(reply, &options.format))
      {
        Ok(reply) => ("answered", reply.cut.clone(), Some(reply)),
        Err(why) => ("failed", Some(why), None),
      },
    };
    chain.push(ChainEntry {
      backend: rung.name().into(),
      model: reply.as_ref().and_then(|reply| reply.model.clone()),
      state: state.into(),
      reason,
      ms: started.elapsed().as_millis() as i64,
    });
    if let Some(reply) = reply {
      let format = answer_format(mode, &options.format);
      return answered(chain, rung.name(), reply, material, format);
    }
    if state == "handed-off" {
      return Outcome {
        backend: Some(BackendRef {
          name: rung.name().into(),
          model: None,
        }),
        chain,
        ..Outcome::default()
      };
    }
  }
  Outcome {
    error: Some(ran_out(&chain)),
    chain,
    ..Outcome::default()
  }
}

/// Whether a picture-reading backend takes the look at all: a look with no picture asks nothing of it,
/// save a `read` look, whose pages may stand in the question alone.
fn takes_pictures(mode: Mode, material: &Material) -> Result<(), String> {
  if material.images.is_empty() && mode != Mode::Read {
    return Err("no picture was taken from the source".into());
  }
  Ok(())
}

/// The outcome of a look a backend answered: the backend that answered, the answer in the format given,
/// and the look's material carried along.
fn answered(
  chain: Vec<ChainEntry>,
  name: &str,
  reply: Reply,
  material: &Material,
  format: String,
) -> Outcome {
  Outcome {
    backend: Some(BackendRef {
      name: name.into(),
      model: reply.model,
    }),
    chain,
    answer: Some(Answer {
      text: reply.text,
      format,
      truncated: reply.cut.is_some(),
    }),
    speech: material.speech.clone(),
    speech_failed: material.speech_failed,
    frames: material.frames.clone(),
    pages: None,
    usage: Usage {
      prompt_tokens: reply.prompt_tokens,
      output_tokens: reply.output_tokens,
      first_token_ms: reply.first_token_ms,
      total_ms: Some(reply.total_ms),
    },
    error: None,
  }
}

/// The error of a look the chain ran out on: every rung's reason, so a caller reading only the error reads
/// why.
fn ran_out(chain: &[ChainEntry]) -> String {
  format!("every backend of the chain failed: {}", rung_reasons(chain).join("; "))
}

/// Each rung of a chain report as a sentence: the backend, what it did, and why.
pub fn rung_reasons(chain: &[ChainEntry]) -> Vec<String> {
  chain
    .iter()
    .map(|entry| {
      format!(
        "{} {}: {}",
        entry.backend,
        entry.state,
        entry.reason.as_deref().unwrap_or("no reason given")
      )
    })
    .collect()
}

/// The format an answer is reported in: `json` where the look asked for it, else the mode's own.
fn answer_format(mode: Mode, asked: &str) -> String {
  if asked == JSON {
    return JSON.into();
  }
  match mode {
    Mode::Read => "markdown".into(),
    _ => "text".into(),
  }
}

const JSON: &str = "json";

/// A rung's reply in the format the look asked for, or why it is none: under `json`, the JSON document
/// alone.
fn shaped(reply: Reply, format: &str) -> Result<Reply, String> {
  if format != JSON {
    return Ok(reply);
  }
  let text = json_document(&reply.text)?;
  Ok(Reply { text, ..reply })
}

/// The JSON document an answer holds: the answer itself where it reads whole, else the first fenced code
/// block of it that reads.
fn json_document(text: &str) -> Result<String, String> {
  use pulldown_cmark::{Event, Parser, Tag, TagEnd};
  let reads = |candidate: &str| serde_json::from_str::<serde_json::Value>(candidate).is_ok();
  let whole = text.trim();
  if reads(whole) {
    return Ok(whole.to_string());
  }
  let mut block: Option<String> = None;
  for event in Parser::new(text) {
    match event {
      Event::Start(Tag::CodeBlock(_)) => block = Some(String::new()),
      Event::Text(part) => {
        if let Some(open) = block.as_mut() {
          open.push_str(&part);
        }
      }
      Event::End(TagEnd::CodeBlock) => {
        if let Some(closed) = block.take()
          && reads(closed.trim())
        {
          return Ok(closed.trim().to_string());
        }
      }
      _ => {}
    }
  }
  Err("the answer holds no JSON document".into())
}

/// The longest answer a backend may write for a look. A `read` look bounds it per look, 4096 where it asks
/// for none, so a dense page's transcription reaches its end; `see` and `watch` answer in 600.
fn max_tokens(mode: Mode, options: &Options) -> i64 {
  match mode {
    Mode::See | Mode::Watch => 600,
    Mode::Read => options.max_tokens,
  }
}

/// A client on the road to the gateway, and the address of `path` under its OpenAI routes.
fn gateway_road(gateway: &Gateway, path: &str) -> Result<(reqwest::Client, String), String> {
  let address = gateway.address.trim_end_matches('/');
  let client = bmo_app_transport::apply(reqwest::Client::builder(), address)
    .build()
    .map_err(|why| format!("the gateway's client could not be built: {why}"))?;
  Ok((client, format!("{address}/v1/{path}")))
}

/// The code and the sentence of a refusal in the OpenAI shape; a body holding none is told as it stands.
fn refused(text: &str) -> (String, String) {
  let value: serde_json::Value = serde_json::from_str(text).unwrap_or_default();
  let error = &value["error"];
  let code = error["code"].as_str().unwrap_or_default().to_string();
  let said = error["message"]
    .as_str()
    .map_or_else(|| text.chars().take(300).collect(), str::to_owned);
  (code, said)
}

async fn answer(
  gateway: &Gateway,
  mode: Mode,
  options: &Options,
  material: &Material,
) -> Result<Reply, String> {
  let key =
    key_in(&gateway.key_file).map_err(|path| format!("no gateway key stands at {}", path.display()))?;
  let (client, url) = gateway_road(gateway, "chat/completions")?;
  let cap = max_tokens(mode, options);
  let body = serde_json::json!({
    "model": AGENT_MODEL,
    "max_tokens": cap,
    "temperature": 0,
    "messages": message(material),
  });
  let started = std::time::Instant::now();
  // The answer is waited for however long it is in coming: the call ends with its answer or its connection.
  let resp = client
    .post(&url)
    .bearer_auth(key)
    .json(&body)
    .send()
    .await
    .map_err(|e| format!("{url}: {e}"))?;
  let status = resp.status();
  let text = resp.text().await.map_err(|e| e.to_string())?;
  if !status.is_success() {
    return Err(format!("{status}: {}", refused(&text).1));
  }
  let value: serde_json::Value =
    serde_json::from_str(&text).map_err(|e| format!("the answer did not read: {e}"))?;
  let (content, cut) = whole_answer(&value, cap)?;
  let timings = value.get("timings");
  let usage = value.get("usage");
  // The engine's own timings are read first, then the API's usage record.
  let count = |timed: &str, used: &str| {
    timings
      .and_then(|t| t.get(timed))
      .and_then(|v| v.as_i64())
      .or_else(|| usage.and_then(|u| u.get(used)).and_then(|v| v.as_i64()))
  };
  let prompt_tokens = count("prompt_n", "prompt_tokens");
  let output_tokens = count("predicted_n", "completion_tokens");
  let first = timings.and_then(|t| t.get("prompt_ms")).and_then(|v| v.as_f64()).map(|v| v as i64);
  Ok(Reply {
    text: content,
    model: value["model"].as_str().map(str::to_owned),
    cut,
    prompt_tokens,
    output_tokens,
    first_token_ms: first,
    total_ms: started.elapsed().as_millis() as i64,
  })
}

/// The text of an answer and, where it was cut at the token cap, why. An answer the engine ended for another
/// reason, or one holding no words, is no answer at all.
fn whole_answer(value: &serde_json::Value, cap: i64) -> Result<(String, Option<String>), String> {
  let choice = value.get("choices").and_then(|c| c.get(0));
  let finish = choice.and_then(|c| c.get("finish_reason")).and_then(|f| f.as_str());
  let content = choice
    .and_then(|c| c.get("message"))
    .and_then(|m| m.get("content"))
    .and_then(|c| c.as_str())
    .unwrap_or_default();
  let cut = match finish {
    None | Some("stop") => None,
    Some("length") => {
      if content.trim().is_empty() {
        return Err(format!("the answer was cut at the {cap}-token cap"));
      }
      Some(format!("the answer was cut at the {cap}-token cap; the text it wrote is kept"))
    }
    Some(other) => return Err(format!("the engine ended its answer on {other}")),
  };
  if content.trim().is_empty() {
    return Err("the engine answered no words".into());
  }
  Ok((content.to_string(), cut))
}

/// The chains as `GET /modes` shows them: what each rung is and whether it stands now.
pub async fn modes(settings: &Settings) -> Vec<ModeInfo> {
  let mut chain = Vec::new();
  for rung in CHAIN {
    let (state, reason, model) = match rung {
      Rung::Agent => standing(&settings.gateway).await,
      Rung::Caller => ("ready", None, None),
    };
    chain.push(ChainRung {
      name: rung.name().into(),
      model,
      state: state.into(),
      reason,
    });
  }
  [Mode::See, Mode::Read, Mode::Watch]
    .into_iter()
    .map(|mode| ModeInfo {
      mode: mode.as_str().into(),
      chain: chain.clone(),
    })
    .collect()
}

/// Whether the agent stands now, why not where it does not, and the model that would answer.
async fn standing(gateway: &Gateway) -> (&'static str, Option<String>, Option<String>) {
  let key = match key_in(&gateway.key_file) {
    Ok(key) => key,
    Err(path) => return ("unconfigured", Some(format!("no key stands at {}", path.display())), None),
  };
  match asked_standing(gateway, &key).await {
    Ok((status, text)) if status.is_success() => {
      let value: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
      ("ready", None, value["model"].as_str().map(str::to_owned))
    }
    Ok((status, text)) => {
      let (code, said) = refused(&text);
      if RESTING.contains(&code.as_str()) {
        ("unconfigured", Some(said), None)
      } else {
        ("down", Some(format!("{status}: {said}")), None)
      }
    }
    Err(why) => ("down", Some(why), None),
  }
}

/// What the gateway answers of the agent: the status and the body.
async fn asked_standing(gateway: &Gateway, key: &str) -> Result<(reqwest::StatusCode, String), String> {
  let (client, url) = gateway_road(gateway, &format!("models/{AGENT_MODEL}"))?;
  let resp = client.get(&url).bearer_auth(key).send().await.map_err(|e| format!("{url}: {e}"))?;
  let status = resp.status();
  let text = resp.text().await.map_err(|e| e.to_string())?;
  Ok((status, text))
}
