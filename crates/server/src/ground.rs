//! Whom one call reaches on this machine, and the one opening of the source it names by path
//! (docs/api.md, 「What a caller asks」).
//!
//! A call reaches the folders its turn's agent stands on and nothing else: every path its sources
//! name is judged by an opening beneath one of them, so the file judged is the file the look later reads,
//! nothing outward is followed, a link laid inside a folder leads nowhere out and `..` climbs nothing. No
//! hand keeps the machine whole by an identity or a marker of its own: the folders that are the caller's own
//! are the ones the receiver answers for the turn's agent from the relations it keeps, and a call whose ground
//! cannot be read is refused rather than let reach every path.
//!
//! The opening is the base library's, the one every unit taking a caller's path stands on. What is held here
//! is only the reading of the turn's agent and the ask of whose folders those are, which the receiver answers
//! for a turn's supervisor. The hosted tool asks it under the agency's key first, as the call is the agency's.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::AtomicBool;

use bmo_eye_client::send_keyed;
use serde_json::Value;

use crate::admission::NAMESPACE;
use crate::config::Settings;

/// The turn variable naming the agent the turn is, which the receiver answers a ground for.
const AGENT_VARIABLE: &str = "BMO_TURN_AGENT";

/// Where a call finds the receiver: its address and the token it takes, named by the environment the call is
/// handed or by this file under the data root (the receiver's `docs/chat-mcp.md`, 「Where each unit is
/// found」).
const RECEIVER_FILE: &str = "env/receiver.env";
const RECEIVER_ADDRESS: &str = "RECEIVER_ADDRESS";
const RECEIVER_TOKEN: &str = "RECEIVER_TOKEN";

/// The unit whose key the hosted tool's calls are made under: the one that runs it.
pub const HOST_NAMESPACE: &str = "agency";

/// The one sentence answering every path the caller's ground does not reach. It says nothing of the file, so a
/// path that stands and one that does not are answered alike, and so is a path that runs out of the ground
/// through a link.
pub const OUTSIDE: &str = "path-outside: the path is not one of the caller's own";

/// Whom one call reaches on this machine: the folders that are the caller's own, and nothing else.
pub struct Ground {
  /// The relation store's subject the receiver answered the call's ground for (`user:<account>` or
  /// `unit:<unit>`), where the call was asked of it.
  subject: Option<String>,
  /// The folders the receiver answered for that subject. No folder is required to stand yet: an answered
  /// folder says where the caller's work may be, and the opening of a path decides by walking beneath it.
  folders: Vec<PathBuf>,
}

impl Ground {
  /// The standing of a call that reaches these folders and nothing else.
  pub fn own(folders: Vec<PathBuf>) -> Self {
    Self {
      subject: None,
      folders,
    }
  }

  /// The standing of the hand the call comes from, read afresh for every call. `session` is the record the
  /// tool host hands a call of its own; the command's own step carries none and is read from the environment
  /// alone.
  ///
  /// No hand keeps the machine whole by an identity or a marker of its own. The folders that are the caller's
  /// own are the ones the receiver answers for the turn's agent, from the relations that name the agent's
  /// account or organisation unit: a hand naming a turn's agent is answered for that agent, and a hand naming
  /// none is asked of the receiver all the same and refused by its answer. Nothing is opened before that
  /// answer has been read, and a call whose ground cannot be read is refused rather than let reach every path.
  pub async fn of(session: Option<&Value>, settings: &Settings) -> Result<Self, String> {
    Self::asked(agent_of(session).as_deref(), settings).await
  }

  /// The standing of a hand naming `agent`, or naming none, asked of the receiver under the eye's key where
  /// the data root holds one. The service reaches it with the agent a look names, since it holds no turn of
  /// its own.
  pub async fn asked(agent: Option<&str>, settings: &Settings) -> Result<Self, String> {
    Self::read_off_receiver(agent, settings.identity_key(NAMESPACE), settings).await
  }

  /// The standing of a call of the hosted tool, asked of the receiver under the agency's key where the data
  /// root holds one.
  pub async fn hosted(session: Option<&Value>, settings: &Settings) -> Result<Self, String> {
    let key = settings.identity_key(HOST_NAMESPACE);

    Self::read_off_receiver(agent_of(session).as_deref(), key, settings).await
  }

  async fn read_off_receiver(
    agent: Option<&str>,
    key: Option<String>,
    settings: &Settings,
  ) -> Result<Self, String> {
    let named = receiver(settings).filter(|(_, token)| token.is_some() || key.is_some());
    let (address, token) = named.ok_or_else(|| {
      format!(
        "ground-unknown: the receiver is named nowhere this call reads, so whose folders are the caller's own \
         cannot be read; it stands in {RECEIVER_FILE} under the data root"
      )
    })?;
    let answered = acting_ground(&address, key.as_deref(), token.as_deref(), agent).await?;

    let subject = answered.get("subject").and_then(Value::as_str).map(str::to_owned);

    let folders: Vec<PathBuf> = answered
      .get("folders")
      .and_then(Value::as_array)
      .map(|held| held.iter().filter_map(Value::as_str).map(PathBuf::from).collect())
      .unwrap_or_default();

    if folders.is_empty() {
      return Err(
        "ground-unknown: the receiver answered no folder of the caller's own, so the call is refused rather \
         than let reach every path"
          .to_string(),
      );
    }

    Ok(Self { subject, folders })
  }

  /// The relation subject the receiver answered these folders for, where it named one.
  pub fn subject(&self) -> Option<&str> {
    self.subject.as_deref()
  }

  /// Where the source a word names stands, judged for this call: the place it resolves to, answered for the
  /// look to be asked of, or why the call may not name it. Nothing of the file is read here; the opening
  /// judges it and is closed again.
  pub fn resolved(&self, word: &str) -> Result<String, String> {
    let named = absolute(word);
    let said = format!("the source {} is no file to look at", named.display());
    let opened = self.opening().open_read(&named).map_err(|why| refusing(&why, &said))?;

    if !opened.metadata().map_err(|why| refusing(&why, &said))?.is_file() {
      return Err(said);
    }

    Ok(named.to_string_lossy().into_owned())
  }

  /// How many bytes the file at a path this ground reaches holds, judged the same way and by no second opening.
  pub fn measure(&self, path: &str) -> Result<u64, String> {
    let named = Path::new(path);
    let said = format!("{path} is no file to look at");

    let opened = self.opening().open_read(named).map_err(|why| refusing(&why, &said))?;

    Ok(opened.metadata().map_err(|why| refusing(&why, &said))?.len())
  }

  /// The bytes of a path the call named, opened beneath its own ground and nowhere else.
  pub fn read(&self, path: &str) -> Result<Vec<u8>, String> {
    let mut opened = self
      .opening()
      .open_read(Path::new(path))
      .map_err(|why| refusing(&why, &format!("{path} does not read")))?;
    let mut bytes = Vec::new();

    opened
      .read_to_end(&mut bytes)
      .map_err(|why| refusing(&why, &format!("{path} does not read")))?;

    Ok(bytes)
  }

  /// The base library's opening of these folders: the one opening every unit taking a caller's path stands on,
  /// which walks every path beneath them and follows nothing outward.
  fn opening(&self) -> bmo_app_transport::Ground {
    bmo_app_transport::Ground::Own(self.folders.clone())
  }
}

impl std::fmt::Debug for Ground {
  /// The folders the call reaches and nothing else: enough to say what a refused call was reaching for.
  fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    out.debug_tuple("own").field(&self.subject).field(&self.folders).finish()
  }
}

/// The agent the turn is: the one its environment or its record names, read for the receiver to answer a ground for.
pub fn agent_of(session: Option<&Value>) -> Option<String> {
  variable(AGENT_VARIABLE, session)
}

/// One variable of the turn the call is made in: the environment the host hands the call names it, else the run
/// the resident program's place says is going, else the record's own variables do.
fn variable(name: &str, session: Option<&Value>) -> Option<String> {
  std::env::var(name)
    .ok()
    .or_else(|| placed_variable(name, session?))
    .or_else(|| session?.get("variables")?.get(name).and_then(Value::as_str).map(str::to_owned))
    .map(|value| value.trim().to_owned())
    .filter(|value| !value.is_empty())
}

/// One variable of the run a resident program's place names in its `run.json`, read afresh for every call,
/// since one record serves every turn of that program (agency's `docs/tools.md`, 「The turn a request is made
/// in」). A person's turn names none from the place, and so does a record naming no place.
fn placed_variable(name: &str, session: &Value) -> Option<String> {
  let place = session.get("labels")?.get("place")?.as_str()?;
  let run: Value =
    serde_json::from_str(&std::fs::read_to_string(Path::new(place).join("run.json")).ok()?).ok()?;

  if run.get("person").and_then(Value::as_bool) == Some(true) {
    return None;
  }

  run.get("env")?.get(name)?.as_str().map(str::to_owned)
}

/// Where the named source stands, in the one shape both this call's judgement and the service's later reading
/// go by. What stands on the disk is resolved to it, so the file judged is the file looked at and no step of
/// the walk is left to the reader after the judgement; what does not stand is made absolute of its own words,
/// folding every `.` and `..` without asking the disk, since nothing is there to resolve. The opening then
/// judges that place against the caller's ground and reads nothing outward.
fn absolute(word: &str) -> PathBuf {
  let named = Path::new(word);

  if let Ok(standing) = std::fs::canonicalize(named) {
    return standing;
  }

  if named.is_absolute() {
    return norm(named);
  }

  std::env::current_dir()
    .map(|here| norm(&here.join(named)))
    .unwrap_or_else(|_| norm(named))
}

/// A path with every `.` dropped and every `..` taken off the name before it, without asking the disk.
fn norm(path: &Path) -> PathBuf {
  let mut held: Vec<Component<'_>> = Vec::new();

  for part in path.components() {
    match part {
      Component::CurDir => continue,
      Component::ParentDir => {
        held.pop();
      }
      other => held.push(other),
    }
  }

  held.iter().collect()
}

/// The receiver's boundary, as a call finds it: the environment names it, else the env file under the data
/// root does, which the receiver writes as it is deployed. The data root is the folder this unit's own root
/// stands in, and no other place is looked in.
fn receiver(settings: &Settings) -> Option<(String, Option<String>)> {
  let kept = settings
    .root()
    .parent()
    .map(|root| env_file(&root.join(RECEIVER_FILE)))
    .unwrap_or_default();
  let named = |name: &str| {
    std::env::var(name)
      .ok()
      .or_else(|| kept.get(name).cloned())
      .map(|value| value.trim().to_owned())
      .filter(|value| !value.is_empty())
  };

  Some((named(RECEIVER_ADDRESS)?, named(RECEIVER_TOKEN)))
}

/// The values of a `KEY=value` file, each line's key taken before its first `=` and its value after it as it
/// stands: a value holding a `#`, a quote or a `$` is a token, not a directive, so no dotenv reading is put
/// over it. A file that does not stand names nothing.
pub(crate) fn env_file(path: &Path) -> BTreeMap<String, String> {
  let Ok(text) = std::fs::read_to_string(path) else {
    return BTreeMap::new();
  };

  text
    .lines()
    .filter_map(|line| line.split_once('='))
    .map(|(key, value)| (key.trim().to_owned(), value.trim_end_matches('\r').to_owned()))
    .filter(|(key, _)| !key.is_empty())
    .collect()
}

/// The subject the receiver says a hand acts as, with the folders that are its own. A hand naming a turn's
/// agent is asked for that agent; a hand naming none is asked of the receiver with no supervisor, which
/// refuses it. Nothing of the answer is read but the subject and the folders: no field of it opens a path of
/// its own.
async fn acting_ground(
  address: &str,
  key: Option<&str>,
  token: Option<&str>,
  agent: Option<&str>,
) -> Result<Value, String> {
  static SAID: AtomicBool = AtomicBool::new(false);

  let client = bmo_app_transport::client(address)
    .map_err(|why| format!("ground-unknown: the road to the receiver does not build: {why}"))?;
  let asked = match agent {
    Some(name) => format!("{address}/acting-ground?supervisor={}", url_escape(name)),
    None => format!("{address}/acting-ground"),
  };
  let answer = send_keyed(client.get(asked), key, token, "the receiver", &SAID)
    .await
    .map_err(|why| format!("ground-unknown: the receiver did not answer: {why}"))?;
  let status = answer.status();
  let answered: Value = answer
    .json()
    .await
    .map_err(|why| format!("ground-unknown: the receiver answered no answer that reads: {why}"))?;

  if status.is_success() {
    return Ok(answered);
  }

  let sentence = answered
    .get("error")
    .and_then(Value::as_str)
    .unwrap_or_else(|| answered.as_str().unwrap_or("no sentence"));
  let reason = match answered.get("code").and_then(Value::as_str) {
    Some(code) => format!("{code}: {sentence}"),
    None => sentence.to_string(),
  };

  Err(format!("ground-unknown: the receiver answered {status}: {reason}"))
}

/// The supervisor's name as one segment of a query's value.
fn url_escape(name: &str) -> String {
  let mut out = String::with_capacity(name.len());

  for byte in name.bytes() {
    match byte {
      b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(byte as char),
      other => out.push_str(&format!("%{other:02X}")),
    }
  }

  out
}

/// Why an opening failed, in the one sentence that tells nothing of the file where the caller's ground does not
/// reach it, and this unit's own reason where it reaches it and the file would not open.
fn refusing(why: &std::io::Error, said: &str) -> String {
  if why.kind() == std::io::ErrorKind::PermissionDenied {
    return OUTSIDE.to_owned();
  }

  format!("{said}: {why}")
}
