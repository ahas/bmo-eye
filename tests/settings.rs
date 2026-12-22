//! How the settings file is read (`docs/engines.md`): every key is snake_case, and a file that leaves out a
//! required key, or writes it kebab-cased, is refused naming the key it wants.

use eye_server::config::Settings;

#[test]
fn a_file_missing_a_required_key_is_refused_naming_it() {
  const HEAD: &str = "listen = \"127.0.0.1:0\"\nroot = \"/data/eye\"\n";
  for (rest, key) in [
    ("", "token_file"),
    // A key written kebab-cased is not the key.
    ("token-file = \"/data/eye/token\"\n", "token_file"),
    (
      "token_file = \"/data/eye/token\"\n[vision]\naddress = \"http://127.0.0.1:18030/v1\"\nkey_file = \"/data/vision.key\"\n",
      "model",
    ),
  ] {
    let refusal = Settings::parse(&format!("{HEAD}{rest}")).unwrap_err();

    assert!(refusal.contains(key), "{rest}: {refusal}");
  }
}
