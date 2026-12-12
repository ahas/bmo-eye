//! `bmo-eye`: the vision unit's server and its command (`docs/api.md`, `docs/plan.md`).

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use bmo_eye_client::*;
use clap::{Parser, Subcommand};
use eye_server::admission::Account;
use eye_server::chain;
use eye_server::config::{Settings, expand};
use eye_server::ground::{Ground, agent_of};
use eye_server::pool::NodePool;
use eye_server::routes::{App, app};
use eye_server::store::Store;
use eye_server::token::read_or_make_token;
use eye_server::tool::{
  answer_text, client_of_call, default_question, ground_for, ground_of_call, refusal, source_ref,
};

#[derive(Parser)]
#[command(
  name = "bmo-eye",
  version = eye_server::VERSION,
  about = "The vision unit: see, read and watch, through local engine nodes and hosted backends"
)]
struct Cli {
  #[command(subcommand)]
  step: Step,
}

#[derive(Subcommand)]
enum Step {
  /// Answers the noun this command carries: `eye`.
  Nouns,
  /// The vision unit's own sub-verbs, as `bmo eye` hands them.
  Eye {
    #[command(subcommand)]
    step: Eye,
  },
  /// An image, as `bmo see` hands it: the eye group's own first-class verb.
  See(Put),
  /// A document's text, as `bmo read` hands it.
  Read(ReadPut),
  /// A video, as `bmo watch` hands it.
  Watch(Watching),
  /// Runs the service.
  Serve {
    #[arg(long)]
    settings: Option<PathBuf>,
  },
  /// Answers 0 once the service answers ready: the deployment's health command.
  Health {
    #[arg(long)]
    settings: Option<PathBuf>,
  },
  /// Answers one tool call of the tool host's, read from standard input (`docs/plan.md`, 「The tool」).
  Tool {
    #[arg(long)]
    settings: Option<PathBuf>,
  },
}

#[derive(Subcommand)]
enum Eye {
  /// Looks at images and answers a question about them.
  See(Put),
  /// Reads documents and answers their text.
  Read(ReadPut),
  /// Looks at a video and answers a question about it, with what was said in it.
  Watch(Watching),
  /// Lists the looks, newest first.
  Looks {
    #[arg(long, default_value_t = 20)]
    limit: i64,
    #[arg(long)]
    json: bool,
  },
  /// Prints one look.
  Look {
    id: i64,
    #[arg(long)]
    json: bool,
  },
  /// Prints the chains and what stands behind each rung.
  Modes {
    #[arg(long)]
    json: bool,
  },
}

#[derive(clap::Args)]
struct Put {
  /// The sources: a path, an https address or a YouTube link.
  #[arg(required = true)]
  sources: Vec<String>,
  #[arg(short, long)]
  question: Option<String>,
  #[arg(long, default_value = "text")]
  format: String,
  #[arg(long, default_value_t = 600)]
  wait: i64,
  #[arg(long)]
  pages: Option<String>,
  #[arg(long, default_value = "ko")]
  language: String,
  #[arg(long)]
  json: bool,
  #[arg(long)]
  no_tables: bool,
  /// The one backend asked, `local` or `openrouter`; unset, the settings' chain is walked.
  #[arg(long)]
  backend: Option<String>,
  /// The OpenRouter model asked; named alone, it asks OpenRouter.
  #[arg(long)]
  model: Option<String>,
}

/// A `read` verb's arguments: the image verb's own, with the longest transcription a page may run to.
#[derive(clap::Args)]
struct ReadPut {
  #[command(flatten)]
  put: Put,
  /// The longest answer one page may write, in tokens: 1 to 8192 (default 4096).
  #[arg(long)]
  max_tokens: Option<i64>,
}

#[derive(clap::Args)]
struct Watching {
  source: String,
  #[arg(short, long)]
  question: Option<String>,
  #[arg(long, default_value_t = 1.0)]
  fps: f64,
  #[arg(long, default_value_t = 12)]
  max_frames: i64,
  #[arg(long)]
  start: Option<f64>,
  #[arg(long)]
  end: Option<f64>,
  #[arg(long)]
  no_speech: bool,
  #[arg(long, default_value_t = 600)]
  wait: i64,
  #[arg(long)]
  json: bool,
  /// The one backend asked, `local` or `openrouter`; unset, the settings' chain is walked.
  #[arg(long)]
  backend: Option<String>,
  /// The OpenRouter model asked; named alone, it asks OpenRouter.
  #[arg(long)]
  model: Option<String>,
}

// One of the vision unit's sub-verbs, answered as its own exit: the same verb the eye group's first-class
// commands hand over (`bmo see`, `bmo read`, `bmo watch`).
async fn hand(step: Eye) -> ExitCode {
  match command(step).await {
    Ok(()) => ExitCode::SUCCESS,
    Err(e) => {
      eprintln!("bmo-eye: {e}");
      ExitCode::FAILURE
    }
  }
}

fn read_token(settings: &Settings) -> Result<String, String> {
  let path = expand(&settings.token_file);
  std::fs::read_to_string(&path)
    .map(|t| t.trim().to_string())
    .map_err(|e| format!("{}: {e}", path.display()))
}

#[tokio::main]
async fn main() -> ExitCode {
  let cli = Cli::parse();
  match cli.step {
    Step::Nouns => {
      // The unit's own noun, and the eye group's three verbs as the platform's first-class commands
      // (docs/plan.md, 「The noun」).
      for noun in ["eye", "see", "read", "watch"] {
        println!("{noun}\t");
      }
      ExitCode::SUCCESS
    }
    Step::Serve { settings } => match serve(settings).await {
      Ok(()) => ExitCode::SUCCESS,
      Err(e) => {
        eprintln!("bmo-eye: {e}");
        ExitCode::FAILURE
      }
    },
    Step::Health { settings } => match health(settings).await {
      Ok(()) => ExitCode::SUCCESS,
      Err(e) => {
        eprintln!("bmo-eye: {e}");
        ExitCode::FAILURE
      }
    },
    Step::Tool { settings } => {
      tool(settings).await;
      ExitCode::SUCCESS
    }
    Step::See(put) => hand(Eye::See(put)).await,
    Step::Read(put) => hand(Eye::Read(put)).await,
    Step::Watch(watching) => hand(Eye::Watch(watching)).await,
    Step::Eye { step } => hand(step).await,
  }
}

async fn serve(settings: Option<PathBuf>) -> Result<(), String> {
  if let Some(path) = &settings {
    // SAFETY: the server reads its settings before it starts any task.
    unsafe { std::env::set_var("BMO_EYE_SETTINGS", path) };
  }
  let settings = Settings::load()?;
  let root = settings.root();
  std::fs::create_dir_all(&root).map_err(|e| format!("{}: {e}", root.display()))?;
  let token = read_or_make_token(&expand(&settings.token_file))?;
  let store = Store::open(&root)?;
  let listen = settings.listen.clone();
  let pool = Arc::new(NodePool::new(chain::local_rungs(&settings)));
  let account = Account::of(&settings)?;
  let app = app(App {
    settings: Arc::new(settings),
    store: store.clone(),
    token: Arc::new(token),
    pool,
    account: account.clone(),
  });
  let listener = tokio::net::TcpListener::bind(&listen).await.map_err(|e| format!("{listen}: {e}"))?;
  // Only the server that holds the port closes what a stopped one left open; one that cannot bind leaves a
  // live server's looks alone.
  for id in store.close_left_open()? {
    let _ = store.event("look.failed", &serde_json::json!({"id": id}));
  }
  eprintln!("bmo-eye: serving on http://{listen}");
  if let Some(account) = &account {
    account.declare_in_background();
  }
  // Both roads answer this router: the address configured, and the machine's socket beside its port.
  bmo_app_transport::serving(listener, app)
    .with_graceful_shutdown(shutdown())
    .await
    .map_err(|e| e.to_string())
}

async fn shutdown() {
  let _ = tokio::signal::ctrl_c().await;
}

async fn command(step: Eye) -> Result<(), String> {
  let settings = Settings::load()?;
  let token = read_token(&settings)?;
  let client = EyeClient::new(format!("http://{}", settings.listen)).with_token(token);
  // The sources are judged against the folders the receiver answers for the hand this command is run by, and
  // that ground is read only where a source is a path on this machine: a step in an agent's turn reaches that
  // agent's account's folders alone, a step whose ground cannot be read is refused rather than let reach every
  // path, and a step naming only an address opens no folder and is answered with no ground.
  match step {
    Eye::See(p) => {
      let ground = ground_for(&p.sources, &settings).await?;
      put(ground.as_ref(), client, Mode::See, p, None).await
    }
    Eye::Read(r) => {
      let ground = ground_for(&r.put.sources, &settings).await?;
      put(ground.as_ref(), client, Mode::Read, r.put, r.max_tokens).await
    }
    Eye::Watch(w) => {
      let ground = ground_for(std::slice::from_ref(&w.source), &settings).await?;
      let question = w.question.clone().unwrap_or_else(|| default_question(Mode::Watch).into());
      let look = NewLook {
        mode: Mode::Watch,
        question,
        sources: vec![source_ref(ground.as_ref(), &w.source)?],
        options: NewOptions {
          fps: Some(w.fps),
          max_frames: Some(w.max_frames),
          start_s: w.start,
          end_s: w.end,
          speech: Some(!w.no_speech),
          backend: w.backend,
          model: w.model,
          ..NewOptions::default()
        },
        labels: Default::default(),
        agent: agent_of(None),
      };
      show(client, look, w.wait, w.json).await
    }
    Eye::Looks { limit, json } => {
      let page = client.looks(limit).await?;
      if json {
        println!("{}", serde_json::to_string_pretty(&page).map_err(|e| e.to_string())?);
      } else {
        for l in page.items {
          let backend = l.backend.as_ref().map(|b| b.name.clone()).unwrap_or_else(|| "-".into());
          let node = l.backend.as_ref().and_then(|b| b.node.clone()).unwrap_or_else(|| "-".into());
          println!(
            "#{} {} {} {} {} {}ms",
            l.id,
            l.mode,
            l.state,
            backend,
            node,
            l.usage.total_ms.unwrap_or(0)
          );
        }
      }
      Ok(())
    }
    Eye::Look { id, json } => {
      let look = client.look(id).await?;
      if json {
        println!("{}", serde_json::to_string_pretty(&look).map_err(|e| e.to_string())?);
      } else {
        println!("{}", answer_text(&look));
      }
      Ok(())
    }
    Eye::Modes { json } => {
      let modes = client.modes().await?;
      if json {
        println!("{}", serde_json::to_string_pretty(&modes).map_err(|e| e.to_string())?);
      } else {
        for m in modes {
          println!("{}:", m.mode);
          for r in m.chain {
            println!(
              "  {:<10} {:<4} {:<40} {}{}",
              r.name,
              r.node.clone().unwrap_or_default(),
              r.model.clone().unwrap_or_default(),
              r.state,
              r.reason.map(|x| format!(" ({x})")).unwrap_or_default()
            );
          }
        }
      }
      Ok(())
    }
  }
}

async fn put(
  ground: Option<&Ground>,
  client: EyeClient,
  mode: Mode,
  p: Put,
  max_tokens: Option<i64>,
) -> Result<(), String> {
  let question = p.question.clone().unwrap_or_else(|| default_question(mode).into());
  let pages = p
    .pages
    .as_ref()
    .map(|s| s.split(',').filter_map(|w| w.trim().parse::<i64>().ok()).collect());
  // Each sub-verb asks only the options its mode holds (`docs/api.md`, 「Modes」).
  let every_mode = NewOptions {
    format: Some(p.format.clone()),
    backend: p.backend.clone(),
    model: p.model.clone(),
    ..NewOptions::default()
  };
  let look = NewLook {
    mode,
    question,
    sources: p.sources.iter().map(|s| source_ref(ground, s)).collect::<Result<Vec<_>, String>>()?,
    options: match mode {
      Mode::Read => NewOptions {
        pages,
        language: Some(p.language.clone()),
        tables: Some(!p.no_tables),
        max_tokens,
        ..every_mode
      },
      Mode::See | Mode::Watch => every_mode,
    },
    labels: Default::default(),
    agent: agent_of(None),
  };
  show(client, look, p.wait, p.json).await
}

async fn show(client: EyeClient, new: NewLook, wait: i64, json: bool) -> Result<(), String> {
  let mut look = client.create(&new, wait * 1000).await?;
  // Any wait but none waits for the look's end, however long its node takes.
  if wait > 0 {
    while look.state == "queued" || look.state == "running" {
      tokio::time::sleep(std::time::Duration::from_millis(500)).await;
      look = client.look(look.id).await?;
    }
  }
  if json {
    println!("{}", serde_json::to_string_pretty(&look).map_err(|e| e.to_string())?);
  } else {
    let text = answer_text(&look);
    if !text.is_empty() {
      println!("{text}");
    }
    if let Some(s) = &look.speech {
      eprintln!("[speech] {}", s.text.chars().take(200).collect::<String>());
    }
    let backend = look
      .backend
      .as_ref()
      .map(|b| format!("{} {}", b.name, b.node.clone().unwrap_or_default()))
      .unwrap_or_else(|| "-".into());
    let whole = look.ended_at.zip(Some(look.created_at)).map(|(e, c)| e - c).unwrap_or(0);
    eprintln!(
      "[look {} {} {} {}ms whole {}ms]{}",
      look.id,
      look.state,
      backend,
      look.usage.total_ms.unwrap_or(0),
      whole,
      look.error.clone().map(|e| format!(" {e}")).unwrap_or_default()
    );
  }
  if look.state == "failed" {
    return Err(look.error.unwrap_or_else(|| "the look failed".into()));
  }
  Ok(())
}

/// `bmo-eye health`: the deployment's health command, asking the service the settings name.
async fn health(settings: Option<PathBuf>) -> Result<(), String> {
  if let Some(path) = &settings {
    // SAFETY: the process reads its settings before it asks anything.
    unsafe { std::env::set_var("BMO_EYE_SETTINGS", path) };
  }
  let settings = Settings::load()?;
  let token = read_token(&settings)?;
  let client = EyeClient::new(format!("http://{}", settings.listen)).with_token(token);
  let health = client.health().await?;
  if health.ready {
    println!("ready {} {}", health.version, settings.listen);
    Ok(())
  } else {
    Err(health.reason.unwrap_or_else(|| "not ready".into()))
  }
}

/// One call of the tool host's, answered as the tool host's protocol states: the call on standard input, an
/// MCP tool result on standard output (`docs/plan.md`, 「The tool」).
async fn tool(settings: Option<PathBuf>) {
  println!("{}", tool_answer(settings).await);
}

/// The tool result of the call standing on standard input, under the service the settings name.
async fn tool_answer(settings: Option<PathBuf>) -> serde_json::Value {
  use std::io::Read as _;
  let mut raw = String::new();
  if let Err(e) = std::io::stdin().read_to_string(&mut raw) {
    return refusal(&format!("the call did not read: {e}"));
  }
  let call: serde_json::Value = match serde_json::from_str(&raw) {
    Ok(v) => v,
    Err(e) => return refusal(&format!("the call did not read as JSON: {e}")),
  };
  if let Some(path) = &settings {
    // SAFETY: the process reads its settings before it asks the service anything.
    unsafe { std::env::set_var("BMO_EYE_SETTINGS", path) };
  }
  let settings = match Settings::load() {
    Ok(s) => s,
    Err(e) => return refusal(&e),
  };
  let token = match read_token(&settings) {
    Ok(t) => t,
    Err(e) => return refusal(&e),
  };
  // How far the hand the call comes from reaches is read before the service is asked anything, and only where
  // the call names a path on this machine: a call naming only an address opens no folder and is answered with
  // no ground of the caller's, asking the receiver nothing.
  let ground = match ground_of_call(&call, &settings).await {
    Ok(ground) => ground,
    Err(why) => return refusal(&why),
  };
  let client = client_of_call(&settings, token);
  eye_server::tool::answer(&call, &client, ground.as_ref()).await
}
