//! The OpenAPI document (`docs/api.md`, the head): the copy kept in the repository is the one the code writes,
//! at the repository's version.

use eye_server::openapi::openapi_json;

#[test]
fn the_kept_document_is_the_one_the_code_writes() {
  let kept = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/openapi.json")).unwrap();

  assert!(
    kept == openapi_json(),
    "docs/openapi.json differs from what the code writes; write it again with \
     `cargo run -p eye-server --example openapi > docs/openapi.json`"
  );
}
