//! The unit's own bearer token (`docs/api.md`): the content of the settings' token file, which the
//! server writes at its start, readable by its user alone, where the file is missing.

use std::io::Write;
use std::path::Path;

/// What every token the server makes starts with, before its random hex: the platform's mark for a credential
/// it minted, which a secret scan finds it by.
pub const TOKEN_PREFIX: &str = "sk-bmo-";

/// How many random bytes from the system's source a new token holds, written as twice as many hex digits.
const TOKEN_BYTES: usize = 32;

/// A new token: the prefix before the hex of fresh random bytes.
pub fn fresh_token() -> Result<String, String> {
  let mut bytes = [0u8; TOKEN_BYTES];
  getrandom::fill(&mut bytes)
    .map_err(|why| format!("no random bytes could be read for the token: {why}"))?;
  let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
  Ok(format!("{TOKEN_PREFIX}{hex}"))
}

/// The token in `path`, its surrounding whitespace dropped, written there first with a new one where the file
/// is missing. A token the file already holds, with or without the prefix, is read as it stands.
pub fn read_or_make_token(path: &Path) -> Result<String, String> {
  if !path.exists() {
    let token = fresh_token()?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
      .open(path)
      .and_then(|mut file| file.write_all(token.as_bytes()))
      .map_err(|e| format!("{}: {e}", path.display()))?;
  }
  let token = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
  Ok(token.trim().to_string())
}
