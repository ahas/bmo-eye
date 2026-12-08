//! Whom one call reaches on this machine, and how the source it names by path is judged (`docs/api.md`,
//! 「What a caller asks」): the folders that are the account's own and nothing else — answered by the receiver
//! for the account the call acts as, and by no identity or marker of the call's own — and the one sentence
//! for a path beyond that ground, standing or not.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::routing::{any, get};
use axum::{Json, Router};
use bmo_eye_client::EyeClient;
use eye_server::config::Settings;
use eye_server::ground::{Ground, OUTSIDE};
use serde_json::{Value, json};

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
    Settings {
      root: self.root.join("eye").to_string_lossy().into_owned(),
      ..Settings::default()
    }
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

/// A receiver answering the acting-account route with `answer`, and every supervisor it was asked for.
async fn receiver(answer: Value) -> (String, Arc<Mutex<Vec<String>>>) {
  let asked: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
  let held = answer;
  let recorder = asked.clone();
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = format!("http://{}", listener.local_addr().unwrap());
  let route = get(move || {
    let (held, recorder) = (held.clone(), recorder.clone());
    async move {
      recorder.lock().unwrap().push("asked".to_owned());
      Json(held)
    }
  });

  tokio::spawn(async move {
    axum::serve(listener, Router::new().route("/acting-account", route)).await.unwrap()
  });

  (address, asked)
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
    ["asked".to_owned()].to_vec(),
    "the ground is asked once per call"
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

  // A person's turn at the program names no agent's turn, so the account's ground is not read.
  std::fs::write(
    place.join("run.json"),
    json!({ "person": true, "env": { "BMO_TURN_AGENT": "agent-a" } }).to_string(),
  )
  .unwrap();
  let person = Ground::of(Some(&resident), &scratch.settings())
    .await
    .expect_err("a person's turn names none");

  assert!(person.contains("names no agent's turn"), "{person}");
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

  // A step of the command, carrying no record at all, is answered for no supervisor — the account the
  // receiver stands the deployment's own hand under — and judged by the folders that answer.
  let command = Ground::of(None, &scratch.settings()).await.unwrap();

  assert_eq!(command.read(&word(&scratch.mine())).unwrap(), MINE);
  assert_eq!(
    command.resolved(&word(&scratch.private())).expect_err("no record reaches nothing"),
    OUTSIDE
  );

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

  // The record acts for an account but stands in no agent's turn, so whose folders are its own is unanswered.
  let no_turn = Ground::of(Some(&turn(None)), &settings).await.expect_err("no agent names no ground");
  assert!(no_turn.contains("names no agent's turn"), "{no_turn}");

  let (answered, _) = receiver(json!({ "account": ACCOUNT, "administrator": false, "folders": [] })).await;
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
        "/acting-account",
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

  let beyond = eye_server::tool::answer(&call(&scratch.private()), &client, &scratch.own()).await;

  assert_eq!(beyond["isError"], true, "{beyond}");
  assert_eq!(beyond["content"][0]["text"].as_str().unwrap(), format!("bmo-eye: {OUTSIDE}"));
  assert!(asked.lock().unwrap().is_empty(), "a refused source never reaches the service");

  let own = eye_server::tool::answer(&call(&scratch.mine()), &client, &scratch.own()).await;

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
