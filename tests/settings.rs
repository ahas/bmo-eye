//! How the settings file is read (`docs/engines.md`): every key is snake_case, and a file that leaves out a
//! required key, or writes it kebab-cased, is refused naming the key it wants.

use eye_server::config::Settings;

const HEAD: &str = "listen = \"127.0.0.1:0\"\nroot = \"/data/eye\"\n";

#[test]
fn a_file_missing_a_required_key_is_refused_naming_it() {
  // A key written kebab-cased is not the key.
  for rest in ["", "token-file = \"/data/eye/token\"\n"] {
    let refusal = Settings::parse(&format!("{HEAD}{rest}")).unwrap_err();

    assert!(refusal.contains("token_file"), "{rest}: {refusal}");
  }
}

#[test]
fn a_file_naming_the_vision_service_and_openrouter_still_loads() {
  let kept = "token_file = \"/data/eye/token\"\n[vision]\naddress = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
              key_file = \"/data/vision.key\"\n[hosted.openrouter]\nenabled = true\nmodel = \"o/m\"\n";

  Settings::parse(&format!("{HEAD}{kept}")).unwrap();
}
