//! The unit's own bearer token (docs/api.md): a token the server makes is the platform's credential prefix
//! before random hex, and a token written before the prefix is read as it stands.

use std::fs;
use std::path::PathBuf;

use eye_server::token::{TOKEN_PREFIX, read_or_make_token};

/// A folder of the test's own, taken away with it.
struct Scratch(PathBuf);

impl Scratch {
  fn new(name: &str) -> Self {
    let path = std::env::temp_dir().join(format!("bmo-eye-token-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    Self(path)
  }

  fn path(&self) -> &std::path::Path {
    &self.0
  }
}

impl Drop for Scratch {
  fn drop(&mut self) {
    let _ = fs::remove_dir_all(&self.0);
  }
}

/// Whether `token` has the shape a secret scan's `sk-key` finds: `sk-` and at least 20 characters of
/// letters, digits, `_` and `-`. The shapes' crate is no base library this repository may take, so the shape
/// is held here.
fn found_as_sk_key(token: &str) -> bool {
  token.strip_prefix("sk-").is_some_and(|rest| {
    rest.len() >= 20
      && rest.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
  })
}

#[test]
fn a_new_token_is_the_prefix_and_64_random_hex_digits_found_as_an_sk_key() {
  let dir = Scratch::new("new");
  let path = dir.path().join("token");

  let token = read_or_make_token(&path).unwrap();
  let hex = token.strip_prefix(TOKEN_PREFIX).unwrap_or_else(|| panic!("{token} lacks the prefix"));

  assert_eq!(TOKEN_PREFIX, "sk-bmo-");
  assert_eq!(hex.len(), 64);
  assert!(hex.bytes().all(|byte| byte.is_ascii_hexdigit()));
  assert!(found_as_sk_key(&token));
  assert_eq!(fs::read_to_string(&path).unwrap(), token);
  let mode = std::os::unix::fs::PermissionsExt::mode(&fs::metadata(&path).unwrap().permissions());
  assert_eq!(mode & 0o777, 0o600);
  assert_ne!(read_or_make_token(&dir.path().join("another")).unwrap(), token);
}

#[test]
fn a_token_written_before_the_prefix_is_read_as_it_stands() {
  let dir = Scratch::new("bare");
  let path = dir.path().join("token");
  let bare = "a1".repeat(16);
  fs::write(&path, format!("{bare}\n")).unwrap();

  assert_eq!(read_or_make_token(&path).unwrap(), bare);
  assert_eq!(fs::read_to_string(&path).unwrap(), format!("{bare}\n"));
}
