//! Whom one call reaches on this machine, and the one opening of the source it names by path
//! (docs/api.md, 「What a caller asks」).
//!
//! A call acting for an account reaches that account's own folders and nothing else: every path its sources
//! name is judged by an opening beneath one of them, so the file judged is the file the look later reads,
//! nothing outward is followed, a link laid inside a folder leads nowhere out and `..` climbs nothing. A call
//! that keeps the machine whole reaches every path, as it always did: the administrator's account, a run the
//! job runner holds, and any hand the units answer for no account at all.
//!
//! The opening is the base library's, the one every unit taking a caller's path stands on. What is held here
//! is only the reading of whom a call acts as and the ask of whose folders those are, which the receiver
//! answers for a turn's supervisor.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use crate::config::Settings;

/// The turn variable naming the agent the turn is, which the receiver answers a ground for.
const AGENT_VARIABLE: &str = "BMO_TURN_AGENT";

/// The job runner's marker, set once it holds its checkout's lock: a run carrying it is the deployment's own
/// hand and keeps the machine whole.
const JOB_VARIABLE: &str = "BMO_TASK_LOCKED";

/// Where a call finds the receiver: its address and the token it takes, named by the environment the call is
/// handed or by this file under the data root (the receiver's `docs/chat-mcp.md`, 「Where each unit is
/// found」).
const RECEIVER_FILE: &str = "env/receiver.env";
const RECEIVER_ADDRESS: &str = "RECEIVER_ADDRESS";
const RECEIVER_TOKEN: &str = "RECEIVER_TOKEN";

/// The environment naming this machine's data root, where that file stands.
const DATA_DIR: &str = "BMO_DATA_DIR";

/// The one sentence answering every path the caller's ground does not reach. It says nothing of the file, so a
/// path that stands and one that does not are answered alike, and so is a path that runs out of the ground
/// through a link.
pub const OUTSIDE: &str = "path-outside: the path is not one of the caller's own";

/// Whom one call reaches on this machine.
pub struct Ground(bmo_app_transport::Ground);

impl Ground {
  /// The standing of a call whose caller keeps the machine whole: a path opens where it stands, links and all.
  pub fn whole_machine() -> Self {
    Self(bmo_app_transport::Ground::WholeMachine)
  }

  /// The standing of a call that reaches these folders and nothing else. No folder is required to stand yet:
  /// an answered folder says where the caller's work may be, and the opening of a path decides by walking
  /// beneath it.
  pub fn own(folders: Vec<PathBuf>) -> Self {
    Self(bmo_app_transport::Ground::Own(folders))
  }

  /// The standing of the hand the call comes from, read afresh for every call. `session` is the record the
  /// tool host hands a call of its own; the command's own step carries none and is read from the environment
  /// alone.
  ///
  /// A hand acting for no account is the deployment's own and keeps the machine whole. Every other hand is
  /// answered by the receiver, which keeps whose account a turn acts as and which folders are that account's
  /// own; its answer for the administrator's account is the machine whole too. Nothing is opened before that
  /// answer has been read, and a call whose ground cannot be read is refused rather than let reach everything.
  pub async fn of(session: Option<&Value>, settings: &Settings) -> Result<Self, String> {
    // A job's run sits in an account's seat and is still the deployment's own hand: it is named no supervisor
    // the receiver answers, and the material of its check stands outside every account's folder.
    if variable(JOB_VARIABLE, session).is_some() {
      return Ok(Self::whole_machine());
    }

    let agent = variable(AGENT_VARIABLE, session);

    // A hand naming neither an account nor a turn's agent is the deployment's own; a hand naming an account
    // but no agent has no supervisor the receiver can answer a ground for.
    if agent.is_none() && account(session).is_none() {
      return Ok(Self::whole_machine());
    }

    let agent = agent.ok_or_else(|| {
      format!(
        "ground-unknown: the call acts for account {} but names no agent's turn, so whose folders are its own \
         cannot be read",
        account(session).unwrap_or_default()
      )
    })?;
    let (address, token) = receiver(settings).ok_or_else(|| {
      format!(
        "ground-unknown: the receiver is named nowhere this call reads, so whose folders are the caller's own \
         cannot be read; it stands in {RECEIVER_FILE} under the data root"
      )
    })?;
    let answered = acting_account(&address, &token, &agent).await?;

    if answered.get("administrator").and_then(Value::as_bool) == Some(true) {
      return Ok(Self::whole_machine());
    }

    let folders: Vec<PathBuf> = answered
      .get("folders")
      .and_then(Value::as_array)
      .map(|held| held.iter().filter_map(Value::as_str).map(PathBuf::from).collect())
      .unwrap_or_default();

    if folders.is_empty() {
      return Err(format!(
        "ground-unknown: the receiver answered no folder of {agent}'s own, so the look is refused rather than \
         reaching the whole machine"
      ));
    }

    Ok(Self::own(folders))
  }

  /// Where the source a word names stands, judged for this call: the place it resolves to, answered for the
  /// look to be asked of, or why the call may not name it. Nothing of the file is read here; the opening
  /// judges it and is closed again.
  pub fn resolved(&self, word: &str) -> Result<String, String> {
    let named = absolute(word);
    let said = format!("the source {} is no file to look at", named.display());
    let opened = self.0.open_read(&named).map_err(|why| refusing(&why, &said))?;

    if !opened.metadata().map_err(|why| refusing(&why, &said))?.is_file() {
      return Err(said);
    }

    Ok(named.to_string_lossy().into_owned())
  }

  /// How many bytes the file at a path this ground reaches holds, judged the same way and by no second opening.
  pub fn measure(&self, path: &str) -> Result<u64, String> {
    let named = Path::new(path);
    let said = format!("{path} is no file to look at");

    if matches!(self.0, bmo_app_transport::Ground::WholeMachine) {
      return std::fs::metadata(named).map(|held| held.len()).map_err(|why| refusing(&why, &said));
    }

    let opened = self.0.open_read(named).map_err(|why| refusing(&why, &said))?;

    Ok(opened.metadata().map_err(|why| refusing(&why, &said))?.len())
  }

  /// The bytes of a path the call named, opened beneath its own ground and nowhere else.
  pub fn read(&self, path: &str) -> Result<Vec<u8>, String> {
    let mut opened = self
      .0
      .open_read(Path::new(path))
      .map_err(|why| refusing(&why, &format!("{path} does not read")))?;
    let mut bytes = Vec::new();

    opened
      .read_to_end(&mut bytes)
      .map_err(|why| refusing(&why, &format!("{path} does not read")))?;

    Ok(bytes)
  }
}

impl std::fmt::Debug for Ground {
  /// This unit's own folders, or the machine whole: enough to say what a refused call was reaching for.
  fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match &self.0 {
      bmo_app_transport::Ground::WholeMachine => out.write_str("the machine whole"),
      bmo_app_transport::Ground::Own(folders) => out.debug_tuple("own").field(folders).finish(),
    }
  }
}

/// The account a call acts for, as the session record names it: none where it records no owner account, which
/// is the deployment's own hand.
fn account(session: Option<&Value>) -> Option<String> {
  let named = session?.get("ownerAccount")?;

  match named {
    Value::String(text) if !text.trim().is_empty() => Some(text.trim().to_owned()),
    Value::Number(held) => Some(held.to_string()),
    _ => None,
  }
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
/// root does, which the receiver writes as it is deployed. The data root is read from where this unit's own
/// folders stand first, then from the environment, then from this installation's place.
fn receiver(settings: &Settings) -> Option<(String, String)> {
  let kept = data_roots(settings)
    .iter()
    .map(|root| root.join(RECEIVER_FILE))
    .find(|file| file.is_file())
    .map(|file| env_file(&file))
    .unwrap_or_default();
  let named = |name: &str| {
    std::env::var(name)
      .ok()
      .or_else(|| kept.get(name).cloned())
      .map(|value| value.trim().to_owned())
      .filter(|value| !value.is_empty())
  };

  Some((named(RECEIVER_ADDRESS)?, named(RECEIVER_TOKEN)?))
}

/// Where this machine's data root may stand, in the order a call reads it: the folder this unit's own root
/// stands in, the root the environment names, and this installation's own place.
fn data_roots(settings: &Settings) -> Vec<PathBuf> {
  let mut roots: Vec<PathBuf> =
    settings.root().parent().map(|parent| vec![parent.to_path_buf()]).unwrap_or_default();

  if let Some(named) = std::env::var(DATA_DIR).ok().filter(|value| !value.trim().is_empty()) {
    roots.push(PathBuf::from(named));
  }

  roots.push(crate::config::expand("~/.local/share/bmo/data"));
  roots
}

/// The values of a `KEY=value` file, each line's key taken before its first `=` and its value after it as it
/// stands: a value holding a `#`, a quote or a `$` is a token, not a directive, so no dotenv reading is put
/// over it. A file that does not stand names nothing.
fn env_file(path: &Path) -> BTreeMap<String, String> {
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

/// The account the receiver says a supervisor's turn acts as, with the folders that are its own.
async fn acting_account(address: &str, token: &str, agent: &str) -> Result<Value, String> {
  let client = bmo_app_transport::client(address)
    .map_err(|why| format!("ground-unknown: the road to the receiver does not build: {why}"))?;
  let answer = client
    .get(format!("{address}/acting-account?supervisor={}", url_escape(agent)))
    .bearer_auth(token)
    .send()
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

  let reason = answered
    .get("error")
    .and_then(Value::as_str)
    .unwrap_or_else(|| answered.as_str().unwrap_or("no sentence"));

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
