//! A question put into English before a model reads it (`docs/engines.md`, 「The gate」): a question holding a
//! letter outside the Latin script is read by the gate's translations route into English, followed by the
//! instruction to answer in the language it was written in. Nothing is refused for its language: where the
//! settings name no gate, the gate does not answer in time or answers anything but a reading, the question goes
//! on as written, and each outcome is told once in the log.

use std::sync::atomic::AtomicBool;
use std::time::Duration;

use bmo_eye_client::send_keyed;
use serde::Deserialize;
use serde_json::json;

use crate::config::{Gate, expand};

/// The longest the gate is waited on for one question; its translator works through a queue.
pub const CEILING: Duration = Duration::from_secs(120);

/// The tag the gate takes for the language a model is asked in.
const ENGLISH: &str = "en";

#[derive(Deserialize)]
struct Readings {
  readings: Vec<Reading>,
}

#[derive(Deserialize)]
struct Reading {
  text: String,
  whole: bool,
}

/// The text a model is asked for `question`, the gate asked under this unit's `key` where it has one: the
/// question as written where every letter of it is Latin, else the gate's English reading of it, or the question
/// as written where the gate gave none, followed by the instruction to answer in the language it was written in
/// where that language is one `written_in` names. `look` names the look in the log.
pub async fn question(gate: &Gate, key: Option<&str>, question: &str, look: i64) -> String {
  if latin(question) {
    return question.to_owned();
  }

  let english = match read(gate, key, question).await {
    Ok(reading) if reading.whole => {
      eprintln!("bmo-eye: the question of look {look} was put into English by the gate");
      reading.text
    }
    Ok(reading) => {
      eprintln!("bmo-eye: the question of look {look} was put into English only in part by the gate");
      reading.text
    }
    Err(why) => {
      eprintln!("bmo-eye: the question of look {look} goes as written: {why}");
      question.to_owned()
    }
  };

  match written_in(question) {
    Some(language) => format!("{english}\n\nAnswer in {language}."),
    None => english,
  }
}

/// Whether every letter of a text is Latin, so no model is handed it in another script.
pub fn latin(text: &str) -> bool {
  text.chars().filter(|letter| letter.is_alphabetic()).all(
    |letter| matches!(letter, 'a'..='z' | 'A'..='Z' | '\u{00c0}'..='\u{024f}' | '\u{1e00}'..='\u{1eff}'),
  )
}

/// The language a text is written in, by the script of its letters: Hangul for Korean, kana for Japanese, Han
/// characters alone for Chinese; none for any other.
pub fn written_in(text: &str) -> Option<&'static str> {
  let count = |within: fn(char) -> bool| text.chars().filter(|letter| within(*letter)).count();
  let hangul = count(
    |letter| matches!(letter, '\u{ac00}'..='\u{d7a3}' | '\u{1100}'..='\u{11ff}' | '\u{3130}'..='\u{318f}'),
  );
  let kana = count(|letter| matches!(letter, '\u{3040}'..='\u{30ff}'));
  let han = count(|letter| matches!(letter, '\u{4e00}'..='\u{9fff}' | '\u{3400}'..='\u{4dbf}'));

  if hangul > 0 && hangul >= kana {
    Some("Korean")
  } else if kana > 0 {
    Some("Japanese")
  } else if han > 0 {
    Some("Chinese")
  } else {
    None
  }
}

// The gate's one reading of `text` into English, within the ceiling.
async fn read(gate: &Gate, key: Option<&str>, text: &str) -> Result<Reading, String> {
  static SAID: AtomicBool = AtomicBool::new(false);

  let Some(address) = gate.address.as_deref().map(str::trim).filter(|address| !address.is_empty()) else {
    return Err("the settings name no gate".into());
  };
  let path = expand(&gate.token_file);
  let token = match std::fs::read_to_string(&path) {
    Ok(token) => Some(token.trim().to_owned()),
    Err(_) if key.is_some() => None,
    Err(why) => return Err(format!("the gate's token file {} could not be read: {why}", path.display())),
  };
  // The road is the base's: the gate's socket where one answers beside the port of its address on
  // this machine, the address itself everywhere else. Built per call, so a gate that stands after
  // this unit took TCP is reached by its socket on the next question.
  let client = bmo_app_transport::apply(reqwest::Client::builder(), address)
    .build()
    .map_err(|why| format!("the gate's client could not be built: {why}"))?;
  let request = client
    .post(format!("{}/translations", address.trim_end_matches('/')))
    .json(&json!({ "language": ENGLISH, "originals": [text] }))
    .timeout(CEILING);
  let asked = send_keyed(request, key, token.as_deref(), "the gate", &SAID);
  let answer = asked.await.map_err(|why| format!("the gate did not answer: {why}"))?;
  let status = answer.status();

  if !status.is_success() {
    return Err(format!("the gate answered {status}"));
  }

  let readings: Readings =
    answer.json().await.map_err(|why| format!("the gate's answer is no reading: {why}"))?;

  readings
    .readings
    .into_iter()
    .next()
    .ok_or_else(|| "the gate answered no reading".to_owned())
}
