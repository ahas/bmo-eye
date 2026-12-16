//! The chain a look walks: the vision service the settings name, then OpenRouter, then the caller's own
//! model, or the one backend the look names before the caller (`docs/modes.md`). Each rung answers whether it
//! takes the look, and what it answers.

use bmo_eye_client::*;

use crate::config::{Settings, expand};
use crate::media::{Material, message};
use crate::store::Outcome;

/// Why a hosted rung switched on asks nothing: the settings name no model for it.
const OPENROUTER_UNNAMED: &str = "no OpenRouter model is named (hosted.openrouter.model)";
const GEMINI_UNNAMED: &str = "no Gemini model is named (hosted.gemini.model)";

const OPENROUTER_OFF: &str = "OpenRouter is switched off in the settings (hosted.openrouter.enabled)";
const VISION_UNNAMED: &str = "no vision service is named in the settings";

/// One rung of a mode's chain.
#[derive(Debug, Clone)]
pub enum Rung {
  Vision {
    address: String,
    model: String,
    key_file: String,
  },
  OpenRouter {
    address: String,
    model: Option<String>,
    key_file: String,
  },
  Gemini {
    model: Option<String>,
    key_file: Option<String>,
  },
  Caller,
}

/// One rung's answer.
#[derive(Debug, Clone)]
pub struct Reply {
  pub text: String,
  /// Why the answer was cut at the token cap, where it was, so the text is the part it wrote.
  pub cut: Option<String>,
  pub prompt_tokens: Option<i64>,
  pub output_tokens: Option<i64>,
  pub first_token_ms: Option<i64>,
  pub total_ms: i64,
}

impl Rung {
  pub fn name(&self) -> &'static str {
    match self {
      Rung::Vision { .. } => "vision",
      Rung::OpenRouter { .. } => "openrouter",
      Rung::Gemini { .. } => "gemini",
      Rung::Caller => "caller",
    }
  }

  pub fn model(&self) -> Option<String> {
    match self {
      Rung::Vision { model, .. } => Some(model.clone()),
      Rung::OpenRouter { model, .. } | Rung::Gemini { model, .. } => model.clone(),
      Rung::Caller => None,
    }
  }
}

/// The vision rung the settings name, or none where the settings name no `[vision]` section.
pub fn vision_rungs(settings: &Settings) -> Option<Rung> {
  settings.vision.as_ref().map(|v| Rung::Vision {
    address: v.address.clone(),
    model: v.model.clone(),
    key_file: v.key_file.clone(),
  })
}

/// A look's chain.
pub struct Chain {
  pub rungs: Vec<Rung>,
}

impl Chain {
  /// The chain of a look: the one backend its options name, else the settings' order; the caller last.
  pub fn for_mode(settings: &Settings, mode: Mode, options: &Options) -> Chain {
    let openrouter = |model: Option<String>| Rung::OpenRouter {
      address: settings.hosted.openrouter.address.clone(),
      model: model.or_else(|| settings.hosted.openrouter.model.clone()),
      key_file: settings.hosted.openrouter.key_file.clone(),
    };
    let named = options.backend.as_deref().or(options.model.as_ref().map(|_| "openrouter"));
    let mut rungs: Vec<Rung> = match named {
      Some("vision") => vision_rungs(settings).into_iter().collect(),
      // A named rung stands though the settings switch it off, so the chain says why it was not asked.
      Some(_) => vec![openrouter(options.model.clone())],
      None => {
        let mut rungs = vec![];
        if let Some(rung) = vision_rungs(settings) {
          rungs.push(rung);
        }
        if settings.hosted.openrouter.enabled {
          rungs.push(openrouter(None));
        }
        if mode == Mode::Watch && settings.hosted.gemini.enabled {
          rungs.push(Rung::Gemini {
            model: settings.hosted.gemini.model.clone(),
            key_file: settings.hosted.gemini.key_file.clone(),
          });
        }
        rungs
      }
    };
    rungs.push(Rung::Caller);
    Chain { rungs }
  }

  /// Whether this rung takes the look at all, and why not where it does not.
  pub fn takes(
    settings: &Settings,
    rung: &Rung,
    mode: Mode,
    options: &Options,
    material: &Material,
    source_kinds: &[String],
  ) -> Result<(), String> {
    match rung {
      Rung::Vision { key_file, .. } => {
        takes_pictures(mode, material)?;
        let path = expand(key_file);
        match std::fs::read_to_string(&path) {
          Ok(k) if !k.trim().is_empty() => Ok(()),
          _ => Err(format!("no vision key stands at {}", path.display())),
        }
      }
      Rung::OpenRouter {
        key_file, model, ..
      } => {
        if !settings.hosted.openrouter.enabled {
          return Err(OPENROUTER_OFF.into());
        }
        if model.is_none() {
          return Err(OPENROUTER_UNNAMED.into());
        }
        let path = expand(key_file);
        match std::fs::read_to_string(&path) {
          Ok(k) if !k.trim().is_empty() => Ok(()),
          _ => Err(format!("no OpenRouter key stands at {}", path.display())),
        }
      }
      Rung::Gemini { key_file, model } => {
        if mode != Mode::Watch {
          return Err("Gemini takes video only in this chain".into());
        }
        if source_kinds.iter().any(|k| k == "path") {
          return Err("a hosted API cannot reach a path on this machine".into());
        }
        match key_file {
          Some(f) if expand(f).exists() && model.is_some() => Ok(()),
          Some(f) if expand(f).exists() => Err(GEMINI_UNNAMED.into()),
          _ => Err("no Gemini key is configured".into()),
        }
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

  /// Walk the chain and answer from the first backend that does. Every rung is asked in its order: the
  /// vision service first where the settings name one, then the hosted backends. A look waits on the
  /// vision service's own queue to its end; a rung that cannot be reached, answers no 2xx or is refused
  /// fails, and the next rung is asked.
  pub async fn walk(
    &self,
    settings: &Settings,
    mode: Mode,
    options: &Options,
    material: &Material,
    source_kinds: &[String],
  ) -> Outcome {
    let mut chain: Vec<ChainEntry> = Vec::new();
    // A look naming the vision service where the settings name none says so, as a rung that was not asked.
    if options.backend.as_deref() == Some("vision")
      && !self.rungs.iter().any(|rung| matches!(rung, Rung::Vision { .. }))
    {
      chain.push(ChainEntry {
        backend: "vision".into(),
        node: None,
        model: None,
        state: "skipped".into(),
        reason: Some(VISION_UNNAMED.into()),
        ms: 0,
      });
    }
    for rung in &self.rungs {
      let started = std::time::Instant::now();
      let mut entry = ChainEntry {
        backend: rung.name().into(),
        node: None,
        model: rung.model(),
        state: "failed".into(),
        reason: None,
        ms: 0,
      };
      if let Err(why) = Chain::takes(settings, rung, mode, options, material, source_kinds) {
        entry.state = "skipped".into();
        entry.reason = Some(why);
        entry.ms = started.elapsed().as_millis() as i64;
        chain.push(entry);
        continue;
      }
      match rung {
        Rung::Caller => {
          entry.state = "handed-off".into();
          entry.reason = Some("the caller's own model takes this input".into());
          entry.ms = started.elapsed().as_millis() as i64;
          chain.push(entry);
          return Outcome {
            backend: Some(BackendRef {
              name: "caller".into(),
              node: None,
              model: None,
            }),
            chain,
            ..Outcome::default()
          };
        }
        _ => match answer(settings, rung, mode, options, material)
          .await
          .and_then(|reply| shaped(reply, &options.format))
        {
          Ok(reply) => {
            entry.state = "answered".into();
            entry.reason = reply.cut.clone();
            entry.ms = started.elapsed().as_millis() as i64;
            chain.push(entry);
            return answered(
              chain,
              rung.name(),
              None,
              rung.model(),
              reply,
              material,
              answer_format(mode, &options.format),
            );
          }
          Err(why) => {
            entry.state = "failed".into();
            entry.reason = Some(why);
            entry.ms = started.elapsed().as_millis() as i64;
            chain.push(entry);
          }
        },
      }
    }
    Outcome {
      error: Some(ran_out(&chain)),
      chain,
      ..Outcome::default()
    }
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
  node: Option<String>,
  model: Option<String>,
  reply: Reply,
  material: &Material,
  format: String,
) -> Outcome {
  Outcome {
    backend: Some(BackendRef {
      name: name.into(),
      node,
      model,
    }),
    chain,
    answer: Some(Answer {
      text: reply.text,
      format,
      truncated: reply.cut.is_some(),
    }),
    speech: material.speech.clone(),
    frames: material.frames.clone(),
    pages: material.pages.clone(),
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

/// Each rung of a chain report as a sentence: the backend and its node, what it did, and why.
pub fn rung_reasons(chain: &[ChainEntry]) -> Vec<String> {
  chain
    .iter()
    .map(|entry| {
      let rung = match &entry.node {
        Some(node) => format!("{} {node}", entry.backend),
        None => entry.backend.clone(),
      };
      format!("{rung} {}: {}", entry.state, entry.reason.as_deref().unwrap_or("no reason given"))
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

async fn answer(
  _settings: &Settings,
  rung: &Rung,
  mode: Mode,
  options: &Options,
  material: &Material,
) -> Result<Reply, String> {
  // Each backend turns its thinking off through its own field; a model left thinking spends the token cap on
  // the thought and is cut before it answers.
  let (url, key_file, model, thinking_off) = match rung {
    Rung::Vision {
      address,
      model,
      key_file,
    } => (
      format!("{address}/chat/completions"),
      key_file,
      model,
      ("chat_template_kwargs", serde_json::json!({"enable_thinking": false})),
    ),
    Rung::OpenRouter {
      address,
      model,
      key_file,
    } => (
      format!("{address}/chat/completions"),
      key_file,
      model.as_ref().ok_or(OPENROUTER_UNNAMED)?,
      ("reasoning", serde_json::json!({"enabled": false})),
    ),
    Rung::Gemini { .. } => return Err("the Gemini rung is not built".into()),
    Rung::Caller => return Err("the caller rung answers nothing".into()),
  };
  let key = std::fs::read_to_string(expand(key_file))
    .map_err(|e| format!("{}: {e}", expand(key_file).display()))?;
  let key = key.trim().to_string();
  let cap = max_tokens(mode, options);
  let mut body = serde_json::json!({
    "model": model,
    "max_tokens": cap,
    "temperature": 0,
    "timings_per_token": true,
    "messages": message(material),
  });
  body[thinking_off.0] = thinking_off.1;
  let started = std::time::Instant::now();
  // The node is waited for however long it reads: the call ends with its answer or its connection.
  let resp = reqwest::Client::new()
    .post(&url)
    .bearer_auth(key)
    .json(&body)
    .send()
    .await
    .map_err(|e| format!("{url}: {e}"))?;
  let status = resp.status();
  let text = resp.text().await.map_err(|e| e.to_string())?;
  if !status.is_success() {
    return Err(format!("{status}: {}", text.chars().take(300).collect::<String>()));
  }
  let value: serde_json::Value =
    serde_json::from_str(&text).map_err(|e| format!("the answer did not read: {e}"))?;
  let (content, cut) = whole_answer(&value, cap)?;
  let timings = value.get("timings");
  let prompt_tokens = timings
    .and_then(|t| t.get("prompt_n"))
    .and_then(|v| v.as_i64())
    .or_else(|| value.get("usage").and_then(|u| u.get("prompt_tokens")).and_then(|v| v.as_i64()));
  let output_tokens = timings
    .and_then(|t| t.get("predicted_n"))
    .and_then(|v| v.as_i64())
    .or_else(|| value.get("usage").and_then(|u| u.get("completion_tokens")).and_then(|v| v.as_i64()));
  let first = timings.and_then(|t| t.get("prompt_ms")).and_then(|v| v.as_f64()).map(|v| v as i64);
  Ok(Reply {
    text: content,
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
  let mut out = Vec::new();
  for mode in [Mode::See, Mode::Read, Mode::Watch] {
    let chain = Chain::for_mode(settings, mode, &Options::default());
    let mut rungs = Vec::new();
    for rung in &chain.rungs {
      let (state, reason) = match rung {
        Rung::Vision {
          address,
          model,
          key_file,
        } => {
          let path = expand(key_file);
          match std::fs::read_to_string(&path).map(|k| k.trim().to_string()) {
            Ok(k) if k.is_empty() => {
              ("unconfigured".to_string(), Some(format!("no key stands at {}", path.display())))
            }
            Ok(k) => match vision_models(address, &k).await {
              Ok(listed) if listed.iter().any(|m| m == model) => ("ready".to_string(), None),
              Ok(_) => ("down".to_string(), Some(format!("the vision service serves no model {model}"))),
              Err(e) => ("down".to_string(), Some(e)),
            },
            Err(_) => ("unconfigured".to_string(), Some(format!("no key stands at {}", path.display()))),
          }
        }
        Rung::OpenRouter { model: None, .. } => {
          ("unconfigured".to_string(), Some(OPENROUTER_UNNAMED.to_string()))
        }
        Rung::OpenRouter {
          address, key_file, ..
        } => {
          let path = expand(key_file);
          match std::fs::read_to_string(&path).map(|k| k.trim().to_string()) {
            Ok(k) if k.is_empty() => {
              ("unconfigured".to_string(), Some(format!("no key stands at {}", path.display())))
            }
            Ok(k) => {
              // The key's own record says whether it may spend: a key at a zero limit answers every call 403.
              match key_limit(address, &k).await {
                Ok(Some(limit)) if limit <= 0.0 => {
                  ("unconfigured".to_string(), Some("the key's spending limit is zero".to_string()))
                }
                _ => ("ready".to_string(), None),
              }
            }
            Err(_) => ("unconfigured".to_string(), Some(format!("no key stands at {}", path.display()))),
          }
        }
        Rung::Gemini { key_file, model } => match key_file {
          Some(f) if expand(f).exists() && model.is_none() => {
            ("unconfigured".to_string(), Some(GEMINI_UNNAMED.to_string()))
          }
          Some(f) if expand(f).exists() => ("ready".to_string(), None),
          _ => ("unconfigured".to_string(), Some("no Gemini key is configured".to_string())),
        },
        Rung::Caller => ("ready".to_string(), None),
      };
      rungs.push(ChainRung {
        name: rung.name().into(),
        node: None,
        model: rung.model(),
        state,
        reason,
      });
    }
    out.push(ModeInfo {
      mode: mode.as_str().into(),
      chain: rungs,
    });
  }
  out
}

/// The model ids the vision service lists at `GET {address}/models`, under its bearer key.
async fn vision_models(address: &str, key: &str) -> Result<Vec<String>, String> {
  let resp = reqwest::Client::new()
    .get(format!("{address}/models"))
    .bearer_auth(key)
    .send()
    .await
    .map_err(|e| e.to_string())?;
  if !resp.status().is_success() {
    return Err(format!("the vision service answered {}", resp.status()));
  }
  let value: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
  let listed = value
    .get("data")
    .and_then(|d| d.as_array())
    .map(|items| {
      items
        .iter()
        .filter_map(|item| item.get("id").and_then(|id| id.as_str()).map(str::to_owned))
        .collect()
    })
    .unwrap_or_default();
  Ok(listed)
}

/// What OpenRouter says a key may spend, where it says anything.
async fn key_limit(address: &str, key: &str) -> Result<Option<f64>, String> {
  let resp = reqwest::Client::new()
    .get(format!("{address}/key"))
    .bearer_auth(key)
    .send()
    .await
    .map_err(|e| e.to_string())?;
  if !resp.status().is_success() {
    return Err(format!("{}", resp.status()));
  }
  let value: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
  Ok(value.get("data").and_then(|d| d.get("limit")).and_then(|l| l.as_f64()))
}
