//! The meta-schemas of every draft, which say what a schema of it looks like.
//!
//! They are those that the crate `referencing` bundles, without titles, descriptions, defaults and
//! comments, which change no answer. A text is parsed when something asks for its draft.

use crate::document::Draft;
use serde_json::Value;
use std::sync::OnceLock;

/// The documents that describe `draft`, the main one first.
pub(crate) fn documents(draft: Draft) -> &'static [Value] {
    static DOCUMENTS: [OnceLock<Vec<Value>>; 5] = [const { OnceLock::new() }; 5];
    let (index, text) = match draft {
        Draft::Draft4 => (0, include_str!("../metaschemas/draft4.json")),
        Draft::Draft6 => (1, include_str!("../metaschemas/draft6.json")),
        Draft::Draft7 => (2, include_str!("../metaschemas/draft7.json")),
        Draft::Draft201909 => (3, include_str!("../metaschemas/draft2019-09.json")),
        Draft::Draft202012 | Draft::Unknown => {
            (4, include_str!("../metaschemas/draft2020-12.json"))
        }
    };
    DOCUMENTS[index]
        .get_or_init(|| serde_json::from_str(text).expect("the bundled meta-schemas are JSON"))
}
