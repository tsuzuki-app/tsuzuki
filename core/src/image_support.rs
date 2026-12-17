//! Whether a model accepts the window image, as found by the connection check. The answer is
//! kept in `image_support.json` in the data folder, so that a model that takes no images is
//! never sent one, and nothing is retried while the user types.

use crate::provider::Provider;
use crate::settings::AppPaths;
use serde::{Deserialize, Serialize};

/// The provider, endpoint and model an answer belongs to.
pub(crate) type ModelKey = (Provider, Option<String>, String);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Entry {
    provider: String,
    base_url: Option<String>,
    model: String,
    images: bool,
}

/// What is known about the models, in order of arrival (a later answer replaces an earlier one).
#[derive(Clone, Debug, Default)]
pub(crate) struct ImageSupport(Vec<(ModelKey, bool)>);

fn file(paths: &AppPaths) -> std::path::PathBuf {
    paths.data_dir.join("image_support.json")
}

impl ImageSupport {
    /// Reads the saved answers. A missing or unreadable file means nothing is known.
    pub(crate) fn load(paths: &AppPaths) -> Self {
        let entries: Vec<Entry> = std::fs::read_to_string(file(paths))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        Self(
            entries
                .into_iter()
                .filter_map(|entry| {
                    let provider = Provider::parse_or_default(Some(&entry.provider)).ok()?;
                    Some(((provider, entry.base_url, entry.model), entry.images))
                })
                .collect(),
        )
    }

    /// Whether the model takes images, if that is known.
    pub(crate) fn get(&self, key: &ModelKey) -> Option<bool> {
        self.0
            .iter()
            .find(|(known, _)| known == key)
            .map(|(_, images)| *images)
    }

    /// Remembers an answer for this run only.
    pub(crate) fn remember(&mut self, key: ModelKey, images: bool) {
        self.0.retain(|(known, _)| *known != key);
        self.0.push((key, images));
    }

    /// Remembers an answer and saves all answers. A failed save is only logged: the answer
    /// still holds for this run.
    pub(crate) fn record(&mut self, paths: &AppPaths, key: ModelKey, images: bool) {
        self.remember(key, images);
        let entries: Vec<Entry> = self
            .0
            .iter()
            .map(|((provider, base_url, model), images)| Entry {
                provider: provider.name().to_owned(),
                base_url: base_url.clone(),
                model: model.clone(),
                images: *images,
            })
            .collect();
        let saved = std::fs::create_dir_all(&paths.data_dir)
            .and_then(|()| {
                let text = serde_json::to_string_pretty(&entries)
                    .map_err(|error| std::io::Error::other(error.to_string()))?;
                std::fs::write(file(paths), text)
            })
            .is_ok();
        if !saved {
            log::warn!("could not save which models take images");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths() -> (tempfile::TempDir, AppPaths) {
        let directory = tempfile::tempdir().unwrap();
        let paths = AppPaths {
            config_dir: directory.path().join("config"),
            data_dir: directory.path().join("data"),
        };
        (directory, paths)
    }

    #[test]
    fn answers_are_saved_replaced_and_read_back() {
        let (_directory, paths) = paths();
        let key = (Provider::OpenAi, None, "small".to_owned());
        let other = (
            Provider::Anthropic,
            Some("http://x".to_owned()),
            "m".to_owned(),
        );
        let mut support = ImageSupport::load(&paths);
        assert_eq!(support.get(&key), None);
        support.record(&paths, key.clone(), false);
        support.record(&paths, other.clone(), true);
        support.record(&paths, key.clone(), true);
        let loaded = ImageSupport::load(&paths);
        assert_eq!(loaded.get(&key), Some(true));
        assert_eq!(loaded.get(&other), Some(true));
        // A run-only answer is not saved.
        let mut run = ImageSupport::load(&paths);
        run.remember(key.clone(), false);
        assert_eq!(run.get(&key), Some(false));
        assert_eq!(ImageSupport::load(&paths).get(&key), Some(true));
    }
}
