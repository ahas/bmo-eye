//! What this unit states of itself as it serves (bmo-app-sdk's `docs/attach.md`): the slot it fills.

use std::collections::BTreeMap;

use bmo_app_attach::{Fill, Offer};

/// The attachment: the slot `common/looks`.
pub fn offer() -> Result<Offer, String> {
  Ok(Offer {
    name: BTreeMap::from([("en".to_owned(), "Eye".to_owned())]),
    icon: "i-material-symbols-visibility-outline".to_owned(),
    links: Vec::new(),
    fills: vec![Fill {
      slot: "common/looks".to_owned(),
      settings: Default::default(),
    }],
    section: None,
    removal: None,
    words: BTreeMap::new(),
  })
}
