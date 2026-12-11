//! How the settings file is read (`docs/engines.md`): every key is snake_case, and a file that leaves out a
//! required key, or writes it kebab-cased, is refused naming the key it wants.

use eye_server::config::Settings;

const BACKENDS_OFF: &str = "[hosted.openrouter]\nenabled = false\n[hosted.gemini]\nenabled = false\n";

#[test]
fn reads_the_top_level_and_gate_token_files_as_snake_case() {
  let settings = Settings::parse(&format!(
    "listen = \"127.0.0.1:0\"\nroot = \"/data/eye\"\ntoken_file = \"/data/eye/token\"\n{BACKENDS_OFF}[gate]\ntoken_file = \"/data/gate.token\"\n"
  ))
  .unwrap();

  assert_eq!(settings.token_file, "/data/eye/token");
  assert_eq!(settings.gate.token_file, "/data/gate.token");
}

#[test]
fn refuses_a_file_with_no_token_file_naming_the_key() {
  let refusal = Settings::parse(&format!("listen = \"127.0.0.1:0\"\nroot = \"/data/eye\"\n{BACKENDS_OFF}"))
    .unwrap_err();

  assert!(refusal.contains("token_file"), "{refusal}");
}

#[test]
fn refuses_a_token_file_written_kebab_cased_naming_the_snake_case_key() {
  let refusal = Settings::parse(&format!(
    "listen = \"127.0.0.1:0\"\nroot = \"/data/eye\"\ntoken-file = \"/data/eye/token\"\n{BACKENDS_OFF}"
  ))
  .unwrap_err();

  assert!(refusal.contains("token_file"), "{refusal}");
}
