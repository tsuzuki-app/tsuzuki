//! Evaluates the prediction pipeline on writing in several languages. It needs a real model and
//! an API key, so it is run by hand and never by CI; the tests here use the local mock API.

pub mod dataset;
pub mod report;
pub mod run;
pub mod saved_auth;
pub mod score;

use std::path::{Path, PathBuf};
use tsuzuki_core::Language;

/// The data folder in the source tree.
pub fn default_data_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("data")
}

/// The language that a key such as `ja` or `zh-Hant` names.
pub fn language_from_key(key: &str) -> Option<Language> {
    Language::ALL
        .into_iter()
        .find(|language| language.key().eq_ignore_ascii_case(key.trim()))
}
