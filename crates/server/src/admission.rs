//! Who may call the vision unit beside its own token (`docs/api.md`, 「Wire format」): the relations its
//! `relations.toml` designs, declared to the account service under the unit's own key, and a unit's key, whose
//! relation the account service answers.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::http::Method;
use bmo_chain::{Chain, Designed, identity_key, read_designed};

use crate::attach;
use crate::config::Settings;
use crate::ground::env_file;

/// The namespace of the unit's objects and of its key.
pub const NAMESPACE: &str = "eye";

/// The relations the unit's design holds, compiled in.
const RELATIONS: &str = include_str!("../../../relations.toml");

// The file under the data root that names the account service where the environment names none.
const ACCOUNT_FILE: &str = "env/web.env";

// How long one call to the account service waits, and how long a declaration waits before it asks again.
const ASK_WAIT: Duration = Duration::from_secs(10);
const DECLARE_PAUSE: Duration = Duration::from_secs(5);

/// The relations of the unit's `relations.toml`.
pub fn designed() -> Result<Vec<Designed>, String> {
  read_designed(RELATIONS)
}

/// What a route asks of a key: a relation on an object of the unit's namespace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Need {
  pub relation: &'static str,
  pub object: &'static str,
}

/// What a route needs: a read the `viewer` relation and any other method `editor`, on the object of the kind
/// the path's first segment names. A path no route answers asks as the events do.
pub fn need_of(method: &Method, path: &str) -> Need {
  let relation = if method == Method::GET || method == Method::HEAD { "viewer" } else { "editor" };
  let object = match path.trim_start_matches('/').split('/').next().unwrap_or_default() {
    "looks" => "eye/look:all",
    "uploads" => "eye/upload:all",
    "health" => "eye/health:root",
    "modes" => "eye/mode:all",
    _ => "eye/event:all",
  };

  Need { relation, object }
}

/// The account service the unit declares to and asks.
#[derive(Clone)]
pub struct Account {
  address: String,
  token: String,
  data_root: PathBuf,
  refused_said: Arc<AtomicBool>,
}

impl Account {
  /// The account service `WEB_ADDRESS` names, with the token `WEB_TOKEN` or the file `WEB_TOKEN_FILE` holds:
  /// read from the environment where it names the address, else from the data root's `env/web.env`. None
  /// where neither names one, and an error where one is named with no token that reads.
  pub fn of(settings: &Settings) -> Result<Option<Self>, String> {
    let data_root = settings.data_root();
    let file = std::env::var_os("WEB_ADDRESS")
      .is_none()
      .then(|| env_file(&data_root.join(ACCOUNT_FILE)));
    let named = |name: &str| {
      match &file {
        Some(file) => file.get(name).cloned(),
        None => std::env::var(name).ok(),
      }
      .map(|value| value.trim().to_owned())
      .filter(|value| !value.is_empty())
    };
    let Some(address) = named("WEB_ADDRESS") else {
      return Ok(None);
    };
    let token = match named("WEB_TOKEN") {
      Some(token) => token,
      None => {
        let file = named("WEB_TOKEN_FILE")
          .ok_or("WEB_ADDRESS is set and neither WEB_TOKEN nor WEB_TOKEN_FILE is")?;
        std::fs::read_to_string(&file)
          .map_err(|why| format!("the account service's token {file} cannot be read: {why}"))?
      }
    };
    let token = token.trim().to_owned();
    if token.is_empty() {
      return Err("the account service's token is empty".into());
    }

    Ok(Some(Self {
      address,
      token,
      data_root,
      refused_said: Arc::default(),
    }))
  }

  // Built for each use, so an account service that stands after this unit is reached by its socket.
  fn chain(&self) -> Chain {
    Chain::new(&self.address, &self.token, NAMESPACE, ASK_WAIT).with_road(bmo_app_transport::apply)
  }

  /// The unit's declaration and then its attachment at the address `listening`, made in the background as soon
  /// as the account service answers.
  pub fn declare_in_background(&self, listening: String) {
    let account = self.clone();

    tokio::spawn(async move {
      account.declare().await;
      account.attach(&listening).await;
    });
  }

  async fn declare(&self) {
    let ready = designed().and_then(|lines| Ok((identity_key(&self.data_root, NAMESPACE)?, lines)));
    let (key, lines) = match ready {
      Ok(ready) => ready,
      Err(why) => return eprintln!("bmo-eye: no relation is declared: {why}"),
    };

    match self.chain().declare_when_answered(&key, &lines, DECLARE_PAUSE).await {
      Ok(()) => eprintln!("bmo-eye: {} relations declared to the account service", lines.len()),
      Err(why) => eprintln!("bmo-eye: the relations were not declared: {why}"),
    }
  }

  // The unit's attachment stated at the address `listening` under its key, as soon as the account service
  // answers; a refusal is said once and not asked again.
  async fn attach(&self, listening: &str) {
    let ready = attach::offer().and_then(|offer| Ok((identity_key(&self.data_root, NAMESPACE)?, offer)));
    let (key, offer) = match ready {
      Ok(ready) => ready,
      Err(why) => return eprintln!("bmo-eye: the attachment is not stated: {why}"),
    };
    let web = bmo_app_attach::Account::new(&self.address, &self.token, &key);

    if let Err(why) = web.announce_when_answered(listening, &offer, DECLARE_PAUSE).await {
      eprintln!("bmo-eye: the attachment was not stated: {why}");
    }
  }

  /// Whether the unit behind `key` holds what is needed, asked under this unit's own key too, and once more on
  /// the token alone where the account service refuses that key.
  pub async fn holds(&self, key: &str, need: Need) -> Result<bool, String> {
    let chain = self.chain();
    let asked = match identity_key(&self.data_root, NAMESPACE) {
      Ok(own) => {
        let keyed = chain.clone().keyed(own);
        match keyed.check_caller(key, need.relation, need.object, None).await {
          Err(why) if refused(&why) => {
            if !self.refused_said.swap(true, Ordering::Relaxed) {
              eprintln!("bmo-eye: the account service refused the key; asked again on its token alone");
            }
            chain.check_caller(key, need.relation, need.object, None).await
          }
          answered => answered,
        }
      }
      Err(_) => chain.check_caller(key, need.relation, need.object, None).await,
    };

    asked.map(|verdict| verdict.holds)
  }
}

// Whether the chain's client says the account service refused the call's credentials.
fn refused(why: &str) -> bool {
  ["401", "403"]
    .iter()
    .any(|status| why.starts_with(&format!("the account service answered {status} ")))
}
