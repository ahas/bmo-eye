//! The OpenAPI document (`docs/api.md`, the head): the copy kept in the repository is the one the code writes,
//! at the repository's version, and the tool's output schema (`look.json`) describes the same look.

use std::collections::BTreeSet;

use eye_server::openapi::openapi_json;
use serde_json::Value;

#[test]
fn the_kept_document_is_the_one_the_code_writes() {
  let kept = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/openapi.json")).unwrap();

  assert!(
    kept == openapi_json(),
    "docs/openapi.json differs from what the code writes; write it again with \
     `cargo run -p eye-server --example openapi > docs/openapi.json`"
  );
}

#[test]
fn the_tool_s_output_schema_describes_the_look_the_code_writes() {
  let document: Value = serde_json::from_str(&openapi_json()).unwrap();
  let kept: Value = serde_json::from_str(include_str!("../look.json")).unwrap();
  let components = &document["components"]["schemas"];

  let mut found = Vec::new();
  drift(components, &kept, &components["Look"], "look", &mut found);

  assert!(found.is_empty(), "look.json differs from the code's Look: {found:#?}");
}

/// Adds to `found` where `kept`, a part of `look.json`, parts from `written`, the code's schema for it.
fn drift(components: &Value, kept: &Value, written: &Value, at: &str, found: &mut Vec<String>) {
  let written = resolved(components, written);

  if types(kept) != types(written) || types(kept).is_empty() {
    found.push(format!("{at}: type {:?}, the code's {:?}", types(kept), types(written)));
  }

  if let Some(properties) = kept["properties"].as_object() {
    let theirs = &written["properties"];
    let named: BTreeSet<&String> = properties.keys().collect();
    let coded: BTreeSet<&String> = theirs.as_object().into_iter().flatten().map(|(name, _)| name).collect();

    found.extend(coded.difference(&named).map(|name| format!("{at}: {name} is missing from look.json")));
    found.extend(named.difference(&coded).map(|name| format!("{at}: {name} is not in the code")));
    found.extend(
      required(kept)
        .difference(&required(written))
        .map(|name| format!("{at}: {name} is required by look.json alone")),
    );

    for name in named.intersection(&coded) {
      drift(components, &properties[*name], &theirs[*name], &format!("{at}.{name}"), found);
    }
  }

  if let Some(items) = kept.get("items") {
    drift(components, items, &written["items"], &format!("{at}[]"), found);
  }
}

/// The schema a `$ref` names, or the one branch of an `anyOf` that is not `null`.
fn resolved<'a>(components: &'a Value, schema: &'a Value) -> &'a Value {
  if let Some(reference) = schema["$ref"].as_str() {
    let name = reference.trim_start_matches("#/components/schemas/");

    return resolved(components, &components[name]);
  }

  match schema["anyOf"].as_array() {
    Some(branches) => branches
      .iter()
      .find(|branch| branch["type"] != "null")
      .map_or(schema, |branch| resolved(components, branch)),
    None => schema,
  }
}

/// The value kinds a schema allows, `null` aside: the code leaves an empty field out rather than writing `null`.
fn types(schema: &Value) -> BTreeSet<&str> {
  let named = match &schema["type"] {
    Value::Array(named) => named.iter().collect(),
    named => vec![named],
  };

  named.into_iter().filter_map(Value::as_str).filter(|name| *name != "null").collect()
}

fn required(schema: &Value) -> BTreeSet<&str> {
  schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str).collect()
}
