//! A stand-in for the account service: the keys it knows and the units they belong to, the relations a unit
//! declares to it, and its answer to who may do what, which it reads off those relations as the real one does.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{post, put};
use axum::{Json, Router};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::watch;

/// What a unit declared and the key it declared it under.
#[derive(Clone, Debug)]
pub struct Declaration {
  pub key: String,
  pub lines: Vec<Value>,
}

/// One question of who a key belongs to: the key asked about, and the asker's own key where it named one.
#[derive(Clone, Debug, PartialEq)]
pub struct Check {
  pub key: String,
  pub asker: Option<String>,
}

struct Standing {
  keys: HashMap<String, String>,
  declared: watch::Sender<Option<Declaration>>,
  checks: Mutex<Vec<Check>>,
  /// The status a question asked under the asker's own key is answered with, where not with its answer.
  keyed: Mutex<Option<StatusCode>>,
}

pub struct Account {
  pub address: String,
  standing: Arc<Standing>,
}

fn rank(relation: &str) -> u8 {
  match relation {
    "owner" | "admin" => 3,
    "editor" => 2,
    "viewer" => 1,
    _ => 0,
  }
}

fn header(headers: &HeaderMap, name: &str) -> Option<String> {
  headers.get(name).and_then(|value| value.to_str().ok()).map(str::to_owned)
}

async fn declare(
  State(standing): State<Arc<Standing>>,
  headers: HeaderMap,
  Json(body): Json<Value>,
) -> Json<Value> {
  standing.declared.send_replace(Some(Declaration {
    key: header(&headers, "caller-key").unwrap_or_default(),
    lines: body["relations"].as_array().cloned().unwrap_or_default(),
  }));
  Json(json!({}))
}

// The facets of the slot one of the test's units asks for, as its own file would.
const ASKED: (&str, [&str; 2]) = ("asking", ["common/looks:look", "common/looks:upload"]);

fn asks(caller: &str, opened: &Value) -> bool {
  caller == ASKED.0 && ASKED.1.iter().any(|facet| opened == facet)
}

async fn check(
  State(standing): State<Arc<Standing>>,
  headers: HeaderMap,
  Json(body): Json<Value>,
) -> Response {
  let text = |name: &str| body[name].as_str().unwrap_or_default().to_owned();
  let asker = header(&headers, "caller-key");
  standing.checks.lock().unwrap().push(Check {
    key: text("key"),
    asker: asker.clone(),
  });
  if let Some(status) = *standing.keyed.lock().unwrap()
    && asker.is_some()
  {
    return status.into_response();
  }
  let Some(caller) = standing.keys.get(&text("key")) else {
    return Json(json!({ "caller": null, "holds": false })).into_response();
  };
  let (relation, object) = (text("relation"), text("object"));
  let kind = object.rsplit_once(':').map(|(kind, _)| format!("{kind}:*")).unwrap_or_default();
  let holds = standing.declared.borrow().as_ref().is_some_and(|declared| {
    declared.lines.iter().any(|line| {
      (line["subject"] == format!("service:{caller}") || asks(caller, &line["subject"]))
        && rank(line["relation"].as_str().unwrap_or_default()) >= rank(&relation)
        && (line["object"] == object || line["object"] == kind)
    })
  });
  Json(json!({ "caller": caller, "holds": holds })).into_response()
}

impl Account {
  /// The stand-in answering on a free loopback port, knowing each key as the unit it is given with.
  pub async fn stand(keys: &[(&str, &str)]) -> Account {
    let standing = Arc::new(Standing {
      keys: keys.iter().map(|(key, unit)| ((*key).to_owned(), (*unit).to_owned())).collect(),
      declared: watch::channel(None).0,
      checks: Mutex::default(),
      keyed: Mutex::default(),
    });
    let router = Router::new()
      .route("/relations/designed", put(declare))
      .route("/callers/check", post(check))
      .with_state(standing.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await });
    Account { address, standing }
  }

  /// Every later question asked under the asker's own key is answered `status`.
  pub fn answer_keyed(&self, status: StatusCode) {
    *self.standing.keyed.lock().unwrap() = Some(status);
  }

  /// What was declared, once it has been.
  pub async fn declaration(&self) -> Declaration {
    let mut told = self.standing.declared.subscribe();
    let declared = told.wait_for(Option::is_some).await.unwrap();
    declared.clone().unwrap()
  }

  /// Every question asked so far, in order, and none kept.
  pub fn checks(&self) -> Vec<Check> {
    std::mem::take(&mut self.standing.checks.lock().unwrap())
  }
}
