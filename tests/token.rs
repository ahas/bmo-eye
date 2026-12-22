//! The unit's own bearer token (docs/api.md): a token the server makes is the platform's credential prefix
//! before random hex, and a token written before the prefix is read as it stands.

use std::fs;

use eye_server::token::{TOKEN_PREFIX, read_or_make_token};

use crate::support::Scratch;

#[test]
fn a_new_token_is_the_prefix_and_64_random_hex_digits_for_its_user_alone() {
  let dir = Scratch::new("token-new");
  let path = dir.join("token");

  let token = read_or_make_token(&path).unwrap();
  let hex = token.strip_prefix(TOKEN_PREFIX).unwrap_or_else(|| panic!("{token} lacks the prefix"));

  assert_eq!(TOKEN_PREFIX, "sk-bmo-");
  assert_eq!(hex.len(), 64);
  assert!(hex.bytes().all(|byte| byte.is_ascii_hexdigit()));
  assert_eq!(fs::read_to_string(&path).unwrap(), token);
  let mode = std::os::unix::fs::PermissionsExt::mode(&fs::metadata(&path).unwrap().permissions());
  assert_eq!(mode & 0o777, 0o600);
  assert_ne!(read_or_make_token(&dir.join("another")).unwrap(), token);
}

#[test]
fn a_token_written_before_the_prefix_is_read_as_it_stands() {
  let dir = Scratch::new("token-bare");
  let path = dir.join("token");
  let bare = "a1".repeat(16);
  fs::write(&path, format!("{bare}\n")).unwrap();

  assert_eq!(read_or_make_token(&path).unwrap(), bare);
  assert_eq!(fs::read_to_string(&path).unwrap(), format!("{bare}\n"));
}
