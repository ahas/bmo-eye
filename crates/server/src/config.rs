//! The service's settings: where it listens, where its store stands, the model gateway it asks and
//! the road to the speech node (`docs/engines.md`, 「Where the vision unit
//! stands」).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub struct Settings {
  pub listen: String,
  pub root: String,
  pub token_file: String,
  #[serde(default)]
  pub gateway: Gateway,
  #[serde(default)]
  pub speech: Speech,
  #[serde(default)]
  pub media: Media,
  #[serde(default)]
  pub gate: Gate,
}

/// The model gateway every picture is asked of: its base address, the OpenAI routes under `/v1`, and the file
/// its own key stands in.
#[derive(Debug, Clone, Deserialize)]
pub struct Gateway {
  #[serde(default = "default_gateway_address")]
  pub address: String,
  #[serde(default = "default_gateway_key")]
  pub key_file: String,
}

fn yes() -> bool {
  true
}

fn default_gateway_address() -> String {
  "http://127.0.0.1:18030".into()
}

fn default_gateway_key() -> String {
  "~/.local/share/bmo/data/env/llm-gateway.key".into()
}

impl Default for Gateway {
  fn default() -> Self {
    Gateway {
      address: default_gateway_address(),
      key_file: default_gateway_key(),
    }
  }
}

/// The speech node's CPU speech model, reached through the jake hub (`docs/engines.md`, 「The speech
/// workbench」). No node is named by default: speech stands only once `agent` names the hub agent of the
/// prepared node.
#[derive(Debug, Clone, Deserialize)]
pub struct Speech {
  #[serde(default = "yes")]
  pub enabled: bool,
  #[serde(default)]
  pub agent: String,
  #[serde(default = "default_hub")]
  pub hub: String,
  #[serde(default = "default_hub_env")]
  pub hub_env: String,
  #[serde(default = "default_speech_python")]
  pub python: String,
  #[serde(default = "default_speech_script")]
  pub script: String,
  #[serde(default = "default_speech_model")]
  pub model: String,
  /// The jake console and the interpreter that runs it, which carry the audio to the node.
  #[serde(default = "default_console")]
  pub console: String,
  #[serde(default = "default_bun")]
  pub bun: String,
}

fn default_console() -> String {
  "~/jake/src/console/main.ts".into()
}

fn default_bun() -> String {
  "~/.bun/bin/bun".into()
}

fn default_hub() -> String {
  "http://127.0.0.1:8791".into()
}

fn default_hub_env() -> String {
  "~/.local/share/jake/hub.env".into()
}

fn default_speech_python() -> String {
  "~/eye/venv-whisper/bin/python".into()
}

fn default_speech_script() -> String {
  "~/eye/whisper.py".into()
}

fn default_speech_model() -> String {
  "faster-whisper large-v3 int8 cpu".into()
}

impl Default for Speech {
  fn default() -> Self {
    Speech {
      enabled: true,
      agent: String::new(),
      hub: default_hub(),
      hub_env: default_hub_env(),
      python: default_speech_python(),
      script: default_speech_script(),
      model: default_speech_model(),
      console: default_console(),
      bun: default_bun(),
    }
  }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Media {
  #[serde(default = "default_ffmpeg")]
  pub ffmpeg: String,
  #[serde(default = "default_ytdlp")]
  pub ytdlp: String,
  #[serde(default = "default_work")]
  pub work_dir: String,
}

fn default_ffmpeg() -> String {
  "ffmpeg".into()
}

fn default_ytdlp() -> String {
  "~/.local/share/bmo/data/eye/venv/bin/yt-dlp".into()
}

fn default_work() -> String {
  "~/.local/share/bmo/data/eye/work".into()
}

impl Default for Media {
  fn default() -> Self {
    Media {
      ffmpeg: default_ffmpeg(),
      ytdlp: default_ytdlp(),
      work_dir: default_work(),
    }
  }
}

/// The gate whose translator puts a question into English (`docs/engines.md`, 「The gate」): its base address,
/// none by default, and the file its bearer token stands in.
#[derive(Debug, Clone, Deserialize)]
pub struct Gate {
  #[serde(default)]
  pub address: Option<String>,
  #[serde(default = "default_gate_token")]
  pub token_file: String,
}

fn default_gate_token() -> String {
  "~/.local/share/bmo/data/env/gate.token".into()
}

impl Default for Gate {
  fn default() -> Self {
    Gate {
      address: None,
      token_file: default_gate_token(),
    }
  }
}

/// `~` at the front of a path stands for the home directory.
pub fn expand(path: &str) -> PathBuf {
  if let Some(rest) = path.strip_prefix("~/")
    && let Some(home) = std::env::var_os("HOME")
  {
    return Path::new(&home).join(rest);
  }
  PathBuf::from(path)
}

impl Settings {
  /// The settings file `named`, else the one the environment names in `BMO_EYE_SETTINGS`, else the service's own
  /// under the data root `BMO_DATA_DIR` names. A file that does not stand, a data root named nowhere and a missing
  /// `listen`, `root` or `token_file` each stop the load, naming what is missing.
  pub fn load(named: Option<PathBuf>) -> Result<Settings, String> {
    let named = named.map(OsString::from).or_else(|| std::env::var_os("BMO_EYE_SETTINGS"));
    Settings::read(&Settings::path(named, std::env::var_os("BMO_DATA_DIR"))?)
  }

  /// Where the settings file stands, from the values of `BMO_EYE_SETTINGS` and `BMO_DATA_DIR`.
  pub fn path(named: Option<OsString>, data_root: Option<OsString>) -> Result<PathBuf, String> {
    match named {
      Some(named) => Ok(PathBuf::from(named)),
      None => data_root.map(|root| PathBuf::from(root).join("eye/settings.toml")).ok_or_else(|| {
        "neither BMO_EYE_SETTINGS nor BMO_DATA_DIR is set, so no settings file is named".into()
      }),
    }
  }

  pub fn read(path: &Path) -> Result<Settings, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Settings::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
  }

  pub fn parse(text: &str) -> Result<Settings, String> {
    toml::from_str(text).map_err(|e| e.to_string())
  }

  pub fn root(&self) -> PathBuf {
    expand(&self.root)
  }

  /// The platform's data root: the folder this unit's own root stands in.
  pub fn data_root(&self) -> PathBuf {
    self.root().parent().map(Path::to_path_buf).unwrap_or_default()
  }

  /// The key the unit `namespace` calls under, where the data root holds one.
  pub fn identity_key(&self, namespace: &str) -> Option<String> {
    bmo_chain::identity_key(&self.data_root(), namespace).ok()
  }
}
