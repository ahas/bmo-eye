//! Whom one call reaches on this machine, and how the source it names by path is judged (`docs/api.md`,
//! 「What a caller asks」): the folders that are the account's own and nothing else — answered by the receiver
//! for the account the call acts as, and by no identity or marker of the call's own — and the one sentence
//! for a path beyond that ground, standing or not.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::{Query, Request};
use axum::http::StatusCode;
use axum::routing::{any, get};
use axum::{Json, Router};
use bmo_eye_client::{EyeClient, Mode, NewLook, NewOptions, SourceRef};
use eye_server::config::Settings;
use eye_server::ground::{Ground, OUTSIDE};
use eye_server::tool::{ground_for, ground_of_call};
use serde_json::{Value, json};
use std::collections::HashMap;

const MINE: &[u8] = b"mine";
const PRIVATE: &[u8] = b"the owner's file";
const ACCOUNT: i64 = 88;

/// A data root of the test's own, one account's home folder inside it, and the owner's file outside that home.
struct Scratch {
  root: PathBuf,
  home: PathBuf,
}

impl Scratch {
  fn new(name: &str) -> Self {
    // A turn of the agent running these tests names its own agent in the environment, which a call reads
    // before its record does: every test here names its agent by its record, so none is left standing.
    static CLEAN: std::sync::Once = std::sync::Once::new();
    // SAFETY: done once, before any test of this file reads the variable.
    CLEAN.call_once(|| unsafe { std::env::remove_var("BMO_TURN_AGENT") });

    let made = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("eye-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&made);
    std::fs::create_dir_all(&made).unwrap();

    let root = std::fs::canonicalize(&made).unwrap();
    let home = root.join("accounts").join(ACCOUNT.to_string()).join("home");

    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(root.join("owner")).unwrap();
    std::fs::write(home.join("mine.pdf"), MINE).unwrap();
    std::fs::write(root.join("owner/private.pdf"), PRIVATE).unwrap();

    Self { root, home }
  }

  /// A file of the account's own ground.
  fn mine(&self) -> PathBuf {
    self.home.join("mine.pdf")
  }

  /// A file of the owner's, which no account's own ground holds.
  fn private(&self) -> PathBuf {
    self.root.join("owner/private.pdf")
  }

  /// The settings of a unit whose own folders stand under this data root, which is where a call looks for the
  /// receiver beside them.
  fn settings(&self) -> Settings {
    let eye = self.root.join("eye");
    Settings::parse(&format!(
      "listen = \"127.0.0.1:0\"\nroot = {root:?}\ntoken_file = {token:?}\n[hosted.openrouter]\nenabled = false\n[hosted.gemini]\nenabled = false\n",
      root = eye.to_string_lossy(),
      token = eye.join("token").to_string_lossy(),
    ))
    .unwrap()
  }

  /// Names the receiver in this data root's own env file, whose values hold a `#` and a `$` to prove they are
  /// read as they stand.
  fn keeps_receiver(&self, address: &str) {
    std::fs::create_dir_all(self.root.join("env")).unwrap();
    std::fs::write(
      self.root.join("env/receiver.env"),
      format!("RECEIVER_ADDRESS={address}\nRECEIVER_TOKEN=a#token$value\n"),
    )
    .unwrap();
  }

  /// The standing of a call that reaches this account's home and nothing else.
  fn own(&self) -> Ground {
    Ground::own(vec![self.home.clone()])
  }
}

impl Drop for Scratch {
  fn drop(&mut self) {
    let _ = std::fs::remove_dir_all(&self.root);
  }
}

fn word(path: &Path) -> String {
  path.to_string_lossy().into_owned()
}

/// A stand-in receiver answering `GET /acting-ground` as the real one does: `answer` is given the supervisor
/// the call names, and the receiver hands back its status and body. Every supervisor asked is kept, `None` for
/// a call naming none.
pub(crate) async fn receiver_by(
  answer: impl Fn(Option<&str>) -> (StatusCode, Value) + Clone + Send + Sync + 'static,
) -> (String, Arc<Mutex<Vec<Option<String>>>>) {
  let asked: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
  let recorder = asked.clone();
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = format!("http://{}", listener.local_addr().unwrap());
  let route = get(move |Query(query): Query<HashMap<String, String>>| {
    let (answer, recorder) = (answer.clone(), recorder.clone());
    async move {
      let supervisor = query.get("supervisor").cloned();
      let (status, body) = answer(supervisor.as_deref());
      recorder.lock().unwrap().push(supervisor);
      (status, Json(body))
    }
  });

  tokio::spawn(async move {
    axum::serve(listener, Router::new().route("/acting-ground", route)).await.unwrap()
  });

  (address, asked)
}

/// The refusal the receiver answers a call naming no agent.
pub(crate) fn no_agent() -> (StatusCode, Value) {
  (
    StatusCode::CONFLICT,
    json!({ "code": "no-agent",
            "error": "a call naming no agent acts as no account; call it from an agent's own turn" }),
  )
}

/// A stand-in receiver answering every named supervisor `answer`, and a call naming none as the real one does.
async fn receiver(answer: Value) -> (String, Arc<Mutex<Vec<Option<String>>>>) {
  receiver_by(move |supervisor| match supervisor {
    Some(_) => (StatusCode::OK, answer.clone()),
    None => no_agent(),
  })
  .await
}

/// The record of a turn of `agent`, standing for an account.
fn turn(agent: Option<&str>) -> Value {
  json!({
    "holderName": "tester",
    "ownerAccount": ACCOUNT.to_string(),
    "variables": agent.map(|name| json!({ "BMO_TURN_AGENT": name })).unwrap_or_default(),
  })
}

#[test]
fn a_source_of_somebody_else_is_refused_without_saying_whether_it_stands() {
  let scratch = Scratch::new("outside");
  let ground = scratch.own();
  let link = scratch.home.join("looks-mine.pdf");

  std::os::unix::fs::symlink(scratch.private(), &link).unwrap();

  let named = [
    word(&scratch.private()),
    word(&scratch.root.join("owner/absent.pdf")),
    word(&scratch.root.join("nowhere/at/all.pdf")),
    word(&link),
    word(&Path::new(&word(&scratch.home)).join("..").join("owner/private.pdf")),
  ];

  for path in named {
    assert_eq!(ground.resolved(&path).expect_err("nothing beyond the ground reads"), OUTSIDE, "{path}");
    assert_eq!(ground.read(&path).expect_err("so none is read"), OUTSIDE, "{path}");
  }

  assert_eq!(std::fs::read(scratch.private()).unwrap(), PRIVATE, "nothing was read through the link");
}

#[test]
fn a_source_of_the_callers_own_ground_is_judged_measured_and_read() {
  let scratch = Scratch::new("own");
  let ground = scratch.own();

  assert_eq!(ground.resolved(&word(&scratch.mine())).unwrap(), word(&scratch.mine()));
  assert_eq!(ground.read(&word(&scratch.mine())).unwrap(), MINE);
  assert_eq!(ground.measure(&word(&scratch.mine())).unwrap(), MINE.len() as u64);

  let folder = ground.resolved(&word(&scratch.home)).expect_err("a folder is no source");
  assert!(folder.contains("no file"), "{folder}");

  // A file that is simply not there in the caller's own folder says so, and is not answered with the sentence
  // that hides whether a file stands.
  let absent = ground
    .resolved(&word(&scratch.home.join("absent.pdf")))
    .expect_err("nothing absent reads");
  assert!(!absent.starts_with("path-outside"), "{absent}");
}

#[test]
fn a_word_of_the_callers_own_folder_is_taken_where_it_stands() {
  let scratch = Scratch::new("words");
  let ground = scratch.own();
  let home = scratch.home.display();

  // Words that say the same place another way are taken to the file they stand for, so the judged file is the
  // one the look reads: one the disk resolves, and one folded out of its own words where nothing stands partway.
  for word in [format!("{home}/mine.pdf"), format!("{home}/../home/mine.pdf")] {
    assert_eq!(ground.resolved(&word).unwrap(), scratch.mine().to_string_lossy(), "{word}");
  }

  // A word that climbs out of the ground is refused by the same sentence, and so is a relative word of a
  // folder this call reaches nowhere near.
  let climbing = format!("{home}/../../owner/private.pdf");

  assert_eq!(ground.resolved(&climbing).expect_err("nothing outside the ground is reached"), OUTSIDE);
  assert_eq!(
    ground
      .resolved("./outside-of-every-ground.pdf")
      .expect_err("a relative word is judged too"),
    OUTSIDE
  );
}

#[tokio::test]
async fn an_administrators_turn_is_judged_by_its_answered_folders_and_no_flag_of_its_own_opens_any() {
  let scratch = Scratch::new("administrator");
  // The receiver answers the administrator's account the folders that are its own like every other: the flag
  // stands in the answer and nothing of the answer is read but the folders.
  let (answered, _) = receiver(json!({
    "supervisor": "agent-a",
    "account": 1,
    "administrator": true,
    "folders": [word(&scratch.home)],
  }))
  .await;
  scratch.keeps_receiver(&answered);

  let ground = Ground::of(Some(&turn(Some("agent-a"))), &scratch.settings()).await.unwrap();

  assert_eq!(ground.resolved(&word(&scratch.mine())).unwrap(), word(&scratch.mine()));
  assert_eq!(
    ground.resolved(&word(&scratch.private())).expect_err("the owner's file is no ground"),
    OUTSIDE
  );

  // An administrator's turn the receiver answers no folder of is refused like every other: the flag opens
  // nothing of its own.
  let (without, _) =
    receiver(json!({ "supervisor": "agent-a", "account": 1, "administrator": true })).await;
  let kept = scratch.root.join("env/receiver.env");
  std::fs::write(&kept, format!("RECEIVER_ADDRESS={without}\nRECEIVER_TOKEN=a-token\n")).unwrap();

  let refused = Ground::of(Some(&turn(Some("agent-a"))), &scratch.settings())
    .await
    .expect_err("no folder is no ground");

  assert!(refused.contains("no folder"), "{refused}");
}

#[tokio::test]
async fn a_turns_ground_is_read_off_the_receiver_and_holds_it_to_its_own_folders() {
  let scratch = Scratch::new("receiver");
  let (address, asked) = receiver(json!({
    "supervisor": "agent-a",
    "account": ACCOUNT,
    "administrator": false,
    "folders": [word(&scratch.home)],
  }))
  .await;

  scratch.keeps_receiver(&address);

  let ground = Ground::of(Some(&turn(Some("agent-a"))), &scratch.settings()).await.unwrap();

  assert_eq!(ground.resolved(&word(&scratch.mine())).unwrap(), word(&scratch.mine()));
  assert_eq!(
    ground.resolved(&word(&scratch.private())).expect_err("the owner's file is no ground"),
    OUTSIDE
  );
  assert_eq!(
    *asked.lock().unwrap(),
    [Some("agent-a".to_owned())],
    "the ground is asked once per call, for the turn's agent"
  );
}

#[tokio::test]
async fn a_resident_programs_turn_is_read_off_the_run_its_place_names() {
  let scratch = Scratch::new("resident");
  let (address, asked) = receiver(json!({
    "supervisor": "agent-a",
    "account": ACCOUNT,
    "administrator": false,
    "folders": [word(&scratch.home)],
  }))
  .await;

  scratch.keeps_receiver(&address);

  // One record serves every turn of a resident program: it names the place, never the turn's agent.
  let place = scratch.root.join("place");
  std::fs::create_dir_all(&place).unwrap();
  let mut resident = turn(None);
  resident["labels"] = json!({ "place": word(&place) });

  std::fs::write(place.join("run.json"), json!({ "env": { "BMO_TURN_AGENT": "agent-a" } }).to_string())
    .unwrap();
  let ground = Ground::of(Some(&resident), &scratch.settings()).await.unwrap();

  assert_eq!(ground.read(&word(&scratch.mine())).unwrap(), MINE);
  assert_eq!(ground.resolved(&word(&scratch.private())).expect_err("no ground of its own"), OUTSIDE);
  assert_eq!(asked.lock().unwrap().len(), 1);

  // A person's turn at the program names no agent's turn, so the receiver is asked for no supervisor, and it
  // answers none.
  std::fs::write(
    place.join("run.json"),
    json!({ "person": true, "env": { "BMO_TURN_AGENT": "agent-a" } }).to_string(),
  )
  .unwrap();
  let person = Ground::of(Some(&resident), &scratch.settings())
    .await
    .expect_err("a person's turn names none");

  assert!(person.contains("no-agent"), "{person}");
  assert_eq!(asked.lock().unwrap().last(), Some(&None), "the receiver was asked for no supervisor");
}

#[tokio::test]
async fn a_runs_marker_and_a_step_without_a_record_hold_no_exception_of_their_own() {
  let scratch = Scratch::new("marker");
  let (address, _) = receiver(json!({
    "supervisor": "agent-a",
    "account": ACCOUNT,
    "folders": [word(&scratch.home)],
  }))
  .await;
  scratch.keeps_receiver(&address);

  // A run the job runner holds carries its marker and is judged by the folders answered for its turn's agent
  // like every other: the marker opens nothing of its own.
  let mut running = turn(Some("agent-a"));
  running["variables"]["BMO_TASK_LOCKED"] = json!("1");
  let held = Ground::of(Some(&running), &scratch.settings()).await.unwrap();

  assert_eq!(held.read(&word(&scratch.mine())).unwrap(), MINE);
  assert_eq!(
    held.resolved(&word(&scratch.private())).expect_err("the marker reaches nothing"),
    OUTSIDE
  );

  // A step of the command, carrying no record at all, names no agent and is refused by the receiver's own
  // answer: no hand of its own keeps the machine whole.
  let command = Ground::of(None, &scratch.settings()).await.expect_err("no agent is no ground");

  assert!(command.contains("ground-unknown") && command.contains("no-agent"), "{command}");

  // A hand naming an agent's turn but carrying no account is still a turn's: the receiver answers whose it is.
  let shell =
    Ground::of(Some(&json!({ "variables": { "BMO_TURN_AGENT": "agent-a" } })), &scratch.settings())
      .await
      .unwrap();

  assert_eq!(shell.read(&word(&scratch.mine())).unwrap(), MINE);
}

#[tokio::test]
async fn a_ground_that_cannot_be_read_refuses_the_call_rather_than_reaching_everywhere() {
  let scratch = Scratch::new("unknown");
  let settings = scratch.settings();

  let (answered, _) =
    receiver(json!({ "subject": "user:88", "administrator": false, "folders": [] })).await;
  scratch.keeps_receiver(&answered);
  let no_folders = Ground::of(Some(&turn(Some("agent-a"))), &settings)
    .await
    .expect_err("no folder is no ground");
  assert!(no_folders.contains("no folder"), "{no_folders}");

  // A receiver that refuses the ask is no ground either: the call is refused, not let reach the machine.
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let refusing = format!("http://{}", listener.local_addr().unwrap());

  tokio::spawn(async move {
    axum::serve(
      listener,
      Router::new().route(
        "/acting-ground",
        any(|| async { (StatusCode::FORBIDDEN, Json(json!({ "error": "the supervisor is unknown" }))) }),
      ),
    )
    .await
    .unwrap()
  });

  let kept = scratch.root.join("env/receiver.env");
  std::fs::write(&kept, format!("RECEIVER_ADDRESS={refusing}\nRECEIVER_TOKEN=a-token\n")).unwrap();

  let refused = Ground::of(Some(&turn(Some("agent-a"))), &settings)
    .await
    .expect_err("an unanswered ground refuses");

  assert!(
    refused.contains("ground-unknown") && refused.contains("the supervisor is unknown"),
    "{refused}"
  );
}

#[tokio::test]
async fn a_receiver_named_nowhere_under_this_units_data_root_refuses_the_call() {
  let scratch = Scratch::new("nowhere");

  let refused = Ground::of(Some(&turn(Some("agent-a"))), &scratch.settings())
    .await
    .expect_err("no receiver file beside the unit's root names no receiver");

  assert!(refused.contains("ground-unknown") && refused.contains("named nowhere"), "{refused}");
}

#[tokio::test]
async fn a_call_reaching_for_a_file_of_somebody_else_makes_no_look() {
  let scratch = Scratch::new("entry");
  let asked: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
  let recorder = asked.clone();
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = format!("http://{}", listener.local_addr().unwrap());

  // The service answers nothing of these looks: an ask reaching it would fail there, not here.
  let record = any(move |request: Request<Body>| {
    let recorder = recorder.clone();
    async move {
      recorder.lock().unwrap().push(request.uri().path().to_owned());
      StatusCode::INTERNAL_SERVER_ERROR
    }
  });

  tokio::spawn(async move {
    axum::serve(listener, Router::new().route("/looks", record)).await.unwrap();
  });

  let client = EyeClient::new(&address).with_token("a-token");
  let call = |path: &Path| {
    json!({
      "protocol": 1,
      "kind": "call",
      "entry": "eye/see",
      "arguments": { "path": word(path), "question": "What is shown?" },
      "session": turn(Some("agent-a")),
    })
  };

  let beyond = eye_server::tool::answer(&call(&scratch.private()), &client, Some(&scratch.own())).await;

  assert_eq!(beyond["isError"], true, "{beyond}");
  assert_eq!(beyond["content"][0]["text"].as_str().unwrap(), format!("bmo-eye: {OUTSIDE}"));
  assert!(asked.lock().unwrap().is_empty(), "a refused source never reaches the service");

  let own = eye_server::tool::answer(&call(&scratch.mine()), &client, Some(&scratch.own())).await;

  assert_eq!(
    *asked.lock().unwrap(),
    ["/looks".to_owned()],
    "a source of the caller's own ground is asked of the service, and only it: {own}"
  );
  assert!(
    own["content"][0]["text"]
      .as_str()
      .is_some_and(|text| text.starts_with("bmo-eye: the service:")),
    "{own}"
  );
}

#[tokio::test]
async fn a_call_naming_only_an_address_is_answered_with_no_ground_of_the_callers() {
  let asked: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
  let recorder = asked.clone();
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = format!("http://{}", listener.local_addr().unwrap());

  // The service records the look it is asked for. A call naming only an address opens no folder, so it is
  // answered with no ground of the caller's and reaches the service without the receiver being asked.
  let record = any(move |request: Request<Body>| {
    let recorder = recorder.clone();
    async move {
      recorder.lock().unwrap().push(request.uri().path().to_owned());
      StatusCode::INTERNAL_SERVER_ERROR
    }
  });

  tokio::spawn(async move { axum::serve(listener, Router::new().route("/looks", record)).await.unwrap() });

  let client = EyeClient::new(&address).with_token("a-token");
  let call = json!({
    "protocol": 1,
    "kind": "call",
    "entry": "eye/see",
    "arguments": { "path": "https://example.com/a.png", "question": "What is shown?" },
    "session": turn(Some("agent-a")),
  });

  let answered = eye_server::tool::answer(&call, &client, None).await;

  assert_eq!(
    *asked.lock().unwrap(),
    ["/looks".to_owned()],
    "a call naming only an address reaches the service with no ground: {answered}"
  );
}

#[tokio::test]
async fn a_path_named_with_no_ground_is_refused_rather_than_reaching_the_service() {
  let asked: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
  let recorder = asked.clone();
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = format!("http://{}", listener.local_addr().unwrap());

  let record = any(move |request: Request<Body>| {
    let recorder = recorder.clone();
    async move {
      recorder.lock().unwrap().push(request.uri().path().to_owned());
      StatusCode::INTERNAL_SERVER_ERROR
    }
  });

  tokio::spawn(async move { axum::serve(listener, Router::new().route("/looks", record)).await.unwrap() });

  let client = EyeClient::new(&address).with_token("a-token");
  let call = json!({
    "protocol": 1,
    "kind": "call",
    "entry": "eye/see",
    "arguments": { "path": "/etc/hostname", "question": "What is shown?" },
    "session": turn(Some("agent-a")),
  });

  // A path with no ground handed is refused as no file to look at, and the service is never asked.
  let answered = eye_server::tool::answer(&call, &client, None).await;

  assert_eq!(answered["isError"], true, "{answered}");
  assert!(asked.lock().unwrap().is_empty(), "a path with no ground never reaches the service");
}

/// A stand-in receiver standing for the agents a deployment holds, each answered as the real one answers it:
/// a supervisor of the owner's account, one of another account, an organisation unit's agent, a job's run, a
/// supervisor of an administrator's account, and a call naming none.
struct Hands {
  scratch: Scratch,
  address: String,
  asked: Arc<Mutex<Vec<Option<String>>>>,
  other: PathBuf,
  unit: PathBuf,
  workbench: PathBuf,
}

async fn hands(name: &str) -> Hands {
  let scratch = Scratch::new(name);
  let other = scratch.root.join("accounts/70/home");
  let unit = scratch.root.join("units/5/work");
  let workbench = scratch.root.join("workbench/job-run");

  for folder in [&other, &unit, &workbench] {
    std::fs::create_dir_all(folder).unwrap();
    std::fs::write(folder.join("held.pdf"), folder.to_string_lossy().as_bytes()).unwrap();
  }

  let home = word(&scratch.home);
  let (known, other_folder, unit_folder, bench) =
    (home.clone(), word(&other), word(&unit), word(&workbench));
  let (address, asked) = receiver_by(move |supervisor| match supervisor {
    None => no_agent(),
    Some("room-supervisor") => (
      StatusCode::OK,
      json!({ "supervisor": "room-supervisor", "subject": "user:88", "account": 88, "unit": null,
              "administrator": false, "folders": [known] }),
    ),
    Some("other-supervisor") => (
      StatusCode::OK,
      json!({ "supervisor": "other-supervisor", "subject": "user:70", "account": 70, "unit": null,
              "administrator": false, "folders": [other_folder] }),
    ),
    Some("unit-agent") => (
      StatusCode::OK,
      json!({ "supervisor": "unit-agent", "subject": "unit:5", "account": null, "unit": 5,
              "administrator": false, "folders": [unit_folder] }),
    ),
    Some("job-run") => (
      StatusCode::OK,
      json!({ "supervisor": "job-run", "subject": "user:88", "account": 88, "unit": null,
              "administrator": false, "folders": [bench, known] }),
    ),
    Some("admin-supervisor") => (
      StatusCode::OK,
      json!({ "supervisor": "admin-supervisor", "subject": "user:1", "account": 1, "unit": null,
              "administrator": true, "folders": [known] }),
    ),
    Some(other) => (
      StatusCode::NOT_FOUND,
      json!({ "code": "unknown-supervisor",
              "error": format!("the agency registers no supervisor {other}") }),
    ),
  })
  .await;

  scratch.keeps_receiver(&address);

  Hands {
    scratch,
    address,
    asked,
    other,
    unit,
    workbench,
  }
}

#[tokio::test]
async fn every_kind_of_hand_reaches_the_folders_the_receiver_answers_for_it_and_no_more() {
  let hands = hands("hands").await;
  let settings = hands.scratch.settings();
  let _ = &hands.address;

  // A supervisor of the owner's account: the account's home, and neither another account's nor a unit's.
  let own = Ground::of(Some(&turn(Some("room-supervisor"))), &settings).await.unwrap();

  assert_eq!(own.read(&word(&hands.scratch.mine())).unwrap(), MINE);
  assert_eq!(own.resolved(&word(&hands.other.join("held.pdf"))).unwrap_err(), OUTSIDE);
  assert_eq!(own.resolved(&word(&hands.unit.join("held.pdf"))).unwrap_err(), OUTSIDE);
  assert!(
    format!("{own:?}").contains("user:88"),
    "the subject the receiver answered is kept: {own:?}"
  );

  // Another account's supervisor reaches its own folder and not the first account's.
  let other = Ground::of(Some(&turn(Some("other-supervisor"))), &settings).await.unwrap();

  assert!(other.resolved(&word(&hands.other.join("held.pdf"))).is_ok());
  assert_eq!(other.resolved(&word(&hands.scratch.mine())).unwrap_err(), OUTSIDE);
  assert!(format!("{other:?}").contains("user:70"), "{other:?}");

  // An organisation unit's agent reaches the unit's folders, answered under the unit's subject.
  let unit = Ground::of(Some(&json!({ "variables": { "BMO_TURN_AGENT": "unit-agent" } })), &settings)
    .await
    .unwrap();

  assert!(unit.resolved(&word(&hands.unit.join("held.pdf"))).is_ok());
  assert_eq!(unit.resolved(&word(&hands.scratch.mine())).unwrap_err(), OUTSIDE);
  assert!(format!("{unit:?}").contains("unit:5"), "{unit:?}");

  // A job's run reaches its workbench and the account's home it acts as, and nobody else's.
  let job = Ground::of(Some(&turn(Some("job-run"))), &settings).await.unwrap();

  assert!(job.resolved(&word(&hands.workbench.join("held.pdf"))).is_ok());
  assert!(job.resolved(&word(&hands.scratch.mine())).is_ok());
  assert_eq!(job.resolved(&word(&hands.other.join("held.pdf"))).unwrap_err(), OUTSIDE);

  // An administrator's supervisor is answered like any other: the flag in the answer opens nothing.
  let admin = Ground::of(Some(&turn(Some("admin-supervisor"))), &settings).await.unwrap();

  assert!(admin.resolved(&word(&hands.scratch.mine())).is_ok());
  assert_eq!(admin.resolved(&word(&hands.other.join("held.pdf"))).unwrap_err(), OUTSIDE);
  assert_eq!(admin.resolved(&word(&hands.scratch.private())).unwrap_err(), OUTSIDE);

  // A supervisor the receiver does not know is refused with the receiver's own words.
  let unknown = Ground::of(Some(&turn(Some("stranger"))), &settings).await.expect_err("unknown");

  assert!(
    unknown.contains("ground-unknown") && unknown.contains("unknown-supervisor"),
    "{unknown}"
  );
}

#[tokio::test]
async fn a_hand_naming_an_account_but_no_agent_is_asked_of_the_receiver_and_refused_by_its_answer() {
  let hands = hands("no-agent").await;

  // The record names an account and no agent. No rule of this unit refuses it before the receiver is asked;
  // the receiver's answer does.
  let refused = Ground::of(Some(&turn(None)), &hands.scratch.settings()).await.expect_err("no agent");

  assert!(refused.contains("ground-unknown") && refused.contains("no-agent"), "{refused}");
  assert_eq!(*hands.asked.lock().unwrap(), [None], "the receiver was asked, for no supervisor");
}

#[tokio::test]
async fn the_receiver_is_asked_only_where_a_source_is_a_path_on_this_machine() {
  let hands = hands("asks").await;
  let settings = hands.scratch.settings();
  let words = |list: &[&str]| list.iter().map(|word| (*word).to_owned()).collect::<Vec<_>>();
  let call =
    |path: &str| json!({ "arguments": { "path": path }, "session": turn(Some("room-supervisor")) });

  // Addresses and video pages open no folder: no ground is read and the receiver is asked nothing.
  let addresses = ["https://example.com/a.png", "http://example.com/b.png", "https://youtu.be/abc"];

  assert!(ground_for(&words(&addresses), &settings).await.unwrap().is_none());

  for address in addresses {
    assert!(ground_of_call(&call(address), &settings).await.unwrap().is_none(), "{address}");
  }

  assert!(
    ground_of_call(&json!({ "arguments": {}, "session": turn(Some("room-supervisor")) }), &settings)
      .await
      .unwrap()
      .is_none()
  );
  assert!(hands.asked.lock().unwrap().is_empty(), "no address asked the receiver");

  // A path on this machine asks the receiver once, for the turn's agent.
  let path = word(&hands.scratch.mine());

  assert!(ground_of_call(&call(&path), &settings).await.unwrap().is_some());
  assert_eq!(*hands.asked.lock().unwrap(), [Some("room-supervisor".to_owned())]);

  // One path among addresses is enough to ask: the command's step carries no record and names no agent, so
  // the receiver is asked for none and refuses it.
  let mixed = words(&["https://example.com/a.png", &path]);
  let refused = ground_for(&mixed, &settings)
    .await
    .expect_err("a path among addresses reads the ground");

  assert!(refused.contains("no-agent"), "{refused}");
  assert_eq!(hands.asked.lock().unwrap().last(), Some(&None));
}

/// A service over a stand-in node, whose receiver answers `agent-a` the folder `a`, `agent-b` the folder `b`,
/// anyone else as unknown and a call naming no agent as the real one does. Each folder holds a picture.
struct Looks {
  service: crate::api::Service,
  asked: Arc<Mutex<Vec<Option<String>>>>,
}

impl Looks {
  fn client(&self) -> EyeClient {
    EyeClient::new(&self.service.base).with_token(&self.service.token)
  }

  fn picture(&self, folder: &str) -> String {
    word(&self.service.dir.join(folder).join("pic.png"))
  }

  fn look(&self, agent: Option<&str>, source: SourceRef) -> NewLook {
    NewLook {
      mode: Mode::See,
      question: "What is shown?".into(),
      sources: vec![source],
      options: NewOptions::default(),
      labels: Default::default(),
      agent: agent.map(str::to_owned),
    }
  }

  fn path(&self, agent: Option<&str>, path: String) -> NewLook {
    self.look(agent, SourceRef::Path { path })
  }
}

async fn looks() -> Looks {
  looks_by(None).await
}

/// The same, with the ffmpeg program the looks run set to the one named.
async fn looks_by(ffmpeg: Option<&str>) -> Looks {
  let service = match ffmpeg {
    Some(program) => crate::api::service_running(crate::api::counting(), program).await,
    None => crate::api::service_with(vec![("stand-in", crate::api::counting())], None).await,
  };
  let (a, b) = (service.dir.join("a"), service.dir.join("b"));

  for folder in [&a, &b] {
    std::fs::create_dir_all(folder).unwrap();
    std::fs::write(folder.join("pic.png"), crate::api::png()).unwrap();
  }

  let (a_folder, b_folder) = (word(&a), word(&b));
  let (address, asked) = receiver_by(move |supervisor| match supervisor {
    None => no_agent(),
    Some("agent-a") => (StatusCode::OK, json!({ "subject": "user:1", "folders": [a_folder] })),
    Some("agent-b") => (StatusCode::OK, json!({ "subject": "unit:5", "folders": [b_folder] })),
    Some(other) => (
      StatusCode::NOT_FOUND,
      json!({ "code": "unknown-supervisor", "error": format!("the agency registers no supervisor {other}") }),
    ),
  })
  .await;

  // The service reads the receiver afresh for every look, so the file the harness wrote is put over.
  std::fs::write(
    service.dir.parent().unwrap().join("env/receiver.env"),
    format!("RECEIVER_ADDRESS={address}\nRECEIVER_TOKEN=a-token\n"),
  )
  .unwrap();

  Looks { service, asked }
}

#[tokio::test]
async fn a_look_opens_a_path_only_beneath_the_folders_answered_for_the_agent_it_is_made_for() {
  let looks = looks().await;
  let client = looks.client();

  // Each agent reaches its own folder, and the look keeps the subject the receiver answered.
  let own = client.create(&looks.path(Some("agent-a"), looks.picture("a")), 10_000).await.unwrap();

  assert_eq!(own.state, "done", "{:?}", own.error);
  assert_eq!(own.subject.as_deref(), Some("user:1"));
  assert_eq!(own.sources[0].path.as_deref(), Some(looks.picture("a").as_str()));
  assert_eq!(client.look(own.id).await.unwrap().subject.as_deref(), Some("user:1"));

  let unit = client.create(&looks.path(Some("agent-b"), looks.picture("b")), 10_000).await.unwrap();

  assert_eq!(unit.state, "done", "{:?}", unit.error);
  assert_eq!(unit.subject.as_deref(), Some("unit:5"));

  // Neither reaches the other's folder, whether the file stands or not, and no look is made of it.
  for (agent, path) in [
    ("agent-a", looks.picture("b")),
    ("agent-b", looks.picture("a")),
    ("agent-a", word(&looks.service.dir.join("b/absent.png"))),
    ("agent-a", word(&looks.service.dir.join("a/../b/pic.png"))),
  ] {
    let refused = client.create(&looks.path(Some(agent), path.clone()), 0).await.unwrap_err();

    assert!(refused.starts_with("403") && refused.contains(OUTSIDE), "{agent} {path}: {refused}");
  }

  // A link laid inside a folder leads nowhere out of it.
  let link = looks.service.dir.join("a/link.png");

  std::os::unix::fs::symlink(looks.picture("b"), &link).unwrap();

  let refused = client.create(&looks.path(Some("agent-a"), word(&link)), 0).await.unwrap_err();

  assert!(refused.contains(OUTSIDE), "{refused}");
  assert_eq!(client.looks(50).await.unwrap().items.len(), 2, "a refused path made no look");
}

#[tokio::test]
async fn a_look_naming_no_agent_or_an_unknown_one_reaches_no_path_and_the_receivers_word_stands() {
  let looks = looks().await;
  let client = looks.client();

  let none = client.create(&looks.path(None, looks.picture("a")), 0).await.unwrap_err();

  assert!(
    none.starts_with("403") && none.contains("ground-unknown") && none.contains("no-agent"),
    "{none}"
  );

  let stranger = client.create(&looks.path(Some("stranger"), looks.picture("a")), 0).await.unwrap_err();

  assert!(
    stranger.starts_with("403")
      && stranger.contains("ground-unknown")
      && stranger.contains("unknown-supervisor"),
    "{stranger}"
  );
  assert_eq!(*looks.asked.lock().unwrap(), [None, Some("stranger".to_owned())]);
  assert!(client.looks(50).await.unwrap().items.is_empty());

  // A path that is not absolute is a source the service takes no word of.
  let relative = client.create(&looks.path(Some("agent-a"), "a/pic.png".into()), 0).await.unwrap_err();

  assert!(relative.starts_with("422") && relative.contains("unsupported-source"), "{relative}");
}

#[tokio::test]
async fn addresses_and_uploads_are_answered_with_no_agent_and_ask_the_receiver_nothing() {
  let looks = looks().await;
  let client = looks.client();
  let upload = client.upload(crate::api::png(), "image/png").await.unwrap();

  let uploaded = client
    .create(
      &looks.look(
        None,
        SourceRef::Upload {
          upload_id: upload.id,
        },
      ),
      10_000,
    )
    .await
    .unwrap();

  assert_eq!(uploaded.state, "done", "{:?}", uploaded.error);
  assert_eq!(uploaded.subject, None);

  let address = SourceRef::Url {
    url: "https://example.invalid/a.png".into(),
  };
  let addressed = client.create(&looks.look(None, address), 0).await.unwrap();

  assert_eq!(addressed.subject, None);
  assert!(
    looks.asked.lock().unwrap().is_empty(),
    "no look of an address or an upload asked the receiver"
  );
}

/// An ffmpeg and an ffprobe that keep what they are asked to open, then run the real ones.
fn recording_programs(name: &str) -> (PathBuf, PathBuf) {
  use std::os::unix::fs::PermissionsExt as _;

  let bin = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("eye-{name}-{}", std::process::id()));
  let log = bin.join("asked.log");
  let _ = std::fs::remove_dir_all(&bin);
  std::fs::create_dir_all(&bin).unwrap();

  for program in ["ffmpeg", "ffprobe"] {
    let file = bin.join(program);

    std::fs::write(
      &file,
      format!("#!/bin/sh\necho \"$@\" >> {}\nexec /usr/bin/{program} \"$@\"\n", log.display()),
    )
    .unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
  }

  (bin, log)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_watch_of_a_path_reads_a_copy_of_the_bytes_the_judgement_passed_and_opens_no_path_by_name() {
  let (bin, log) = recording_programs("watch-copy");
  let looks = looks_by(Some(bin.join("ffmpeg").to_str().unwrap())).await;
  let client = looks.client();
  let video = looks.service.dir.join("a/clip.mp4");

  let made = std::process::Command::new("/usr/bin/ffmpeg")
    .args([
      "-v",
      "error",
      "-f",
      "lavfi",
      "-i",
      "testsrc=duration=1:size=64x64:rate=5",
      "-pix_fmt",
      "yuv420p",
    ])
    .arg(&video)
    .status()
    .unwrap();

  assert!(made.success());

  let mut look = looks.path(Some("agent-a"), word(&video));

  look.mode = Mode::Watch;

  let watched = client.create(&look, 20_000).await.unwrap();

  assert_eq!(watched.state, "done", "{:?}", watched.error);
  assert_eq!(watched.subject.as_deref(), Some("user:1"));

  let opened = std::fs::read_to_string(&log).unwrap();

  assert!(
    !opened.contains(&word(&video)),
    "ffmpeg and ffprobe opened the caller's path by name: {opened}"
  );
  assert!(opened.contains("look-") && opened.contains(".video"), "{opened}");
  assert!(video.is_file(), "the caller's own file stays");

  let left = std::fs::read_dir(looks.service.dir.join("work"))
    .map(|dir| dir.flatten().any(|entry| entry.file_name().to_string_lossy().ends_with(".video")))
    .unwrap_or(false);

  assert!(!left, "the copy this service wrote is removed");

  let _ = std::fs::remove_dir_all(&bin);
}

// A receiver answering a unit's key `key_status` and any other bearer the account's folders, and the bearers
// it was sent.
async fn receiver_judging(scratch: &Scratch, key_status: StatusCode) -> Arc<Mutex<Vec<String>>> {
  let asked: Arc<Mutex<Vec<String>>> = Arc::default();
  let kept = asked.clone();
  let folder = word(&scratch.home);
  let route = get(move |headers: axum::http::HeaderMap| {
    let bearer = headers["authorization"].to_str().unwrap().to_owned();
    kept.lock().unwrap().push(bearer.clone());
    let answered = if bearer.starts_with("Bearer key-") && !key_status.is_success() {
      (key_status, Json(json!({ "error": "no" })))
    } else {
      (StatusCode::OK, Json(json!({ "subject": "user:88", "folders": [folder] })))
    };
    async move { answered }
  });
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = format!("http://{}", listener.local_addr().unwrap());
  tokio::spawn(async move {
    axum::serve(listener, Router::new().route("/acting-ground", route)).await.unwrap()
  });
  scratch.keeps_receiver(&address);
  std::fs::create_dir_all(scratch.root.join("env/identity")).unwrap();
  std::fs::write(scratch.root.join("env/identity/agency.token"), "key-agency\n").unwrap();
  asked
}

#[tokio::test]
async fn the_hosted_tool_asks_the_receiver_under_the_agencys_key_and_the_command_under_the_eyes() {
  let call = |scratch: &Scratch| json!({ "arguments": { "path": word(&scratch.mine()) }, "session": turn(Some("agent-a")) });
  let token = "Bearer a#token$value";
  for (name, status, sent) in [
    ("key-taken", StatusCode::OK, vec!["Bearer key-agency"]),
    ("key-401", StatusCode::UNAUTHORIZED, vec!["Bearer key-agency", token]),
    ("key-403", StatusCode::FORBIDDEN, vec!["Bearer key-agency", token]),
  ] {
    let scratch = Scratch::new(name);
    let asked = receiver_judging(&scratch, status).await;

    let ground = ground_of_call(&call(&scratch), &scratch.settings()).await.unwrap().unwrap();

    assert_eq!(ground.subject(), Some("user:88"), "{name}");
    assert_eq!(*asked.lock().unwrap(), sent, "{name}");
  }

  let scratch = Scratch::new("key-409");
  let asked = receiver_judging(&scratch, StatusCode::CONFLICT).await;
  ground_of_call(&call(&scratch), &scratch.settings())
    .await
    .expect_err("the second answer is never asked");
  assert_eq!(*asked.lock().unwrap(), ["Bearer key-agency"]);

  asked.lock().unwrap().clear();
  Ground::of(Some(&turn(Some("agent-a"))), &scratch.settings()).await.unwrap();
  assert_eq!(
    *asked.lock().unwrap(),
    [token],
    "with no key of its own the command sends the receiver's token"
  );

  for (name, status, sent) in [
    ("own-taken", StatusCode::OK, vec!["Bearer key-eye"]),
    ("own-401", StatusCode::UNAUTHORIZED, vec!["Bearer key-eye", token]),
    ("own-403", StatusCode::FORBIDDEN, vec!["Bearer key-eye", token]),
  ] {
    let scratch = Scratch::new(name);
    let asked = receiver_judging(&scratch, status).await;
    std::fs::write(scratch.root.join("env/identity/eye.token"), "key-eye\n").unwrap();

    Ground::of(Some(&turn(Some("agent-a"))), &scratch.settings()).await.unwrap();

    assert_eq!(*asked.lock().unwrap(), sent, "{name}");
  }
}
