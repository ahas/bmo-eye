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

#[test]
fn a_file_with_no_vision_section_leaves_the_vision_unset() {
  let settings = Settings::parse(&format!(
    "listen = \"127.0.0.1:0\"\nroot = \"/data/eye\"\ntoken_file = \"/data/eye/token\"\n{BACKENDS_OFF}"
  ))
  .unwrap();

  assert!(settings.vision.is_none());
}

#[test]
fn the_vision_section_reads_its_three_keys() {
  let settings = Settings::parse(&format!(
    "listen = \"127.0.0.1:0\"\nroot = \"/data/eye\"\ntoken_file = \"/data/eye/token\"\n{BACKENDS_OFF}[vision]\naddress = \"http://127.0.0.1:18030/v1\"\nmodel = \"qwen4-35b-a3b-compact\"\nkey_file = \"/data/vision.key\"\n"
  ))
  .unwrap();

  let vision = settings.vision.as_ref().unwrap();
  assert_eq!(vision.address, "http://127.0.0.1:18030/v1");
  assert_eq!(vision.model, "qwen4-35b-a3b-compact");
  assert_eq!(vision.key_file, "/data/vision.key");
}

#[test]
fn a_vision_section_missing_one_key_is_refused_naming_it() {
  let refusal = Settings::parse(&format!(
    "listen = \"127.0.0.1:0\"\nroot = \"/data/eye\"\ntoken_file = \"/data/eye/token\"\n{BACKENDS_OFF}[vision]\naddress = \"http://127.0.0.1:18030/v1\"\nkey_file = \"/data/vision.key\"\n"
  ))
  .unwrap_err();

  assert!(refusal.contains("model"), "{refusal}");
}
