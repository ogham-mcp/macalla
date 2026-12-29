// SPDX-License-Identifier: MIT
//! What OpenAI-compatible endpoints have refused, kept between runs.
//!
//! `macalla-enhancers` learns in memory, from refused requests, which
//! reasoning level, temperature, response format and reply cap a server and
//! model will not take. Without this, a model that refuses reasoning "none"
//! costs one refused request on every launch. Both apps call [`load`] when
//! History opens and [`save`] after an enhancement or summary has run; the
//! snapshot lives under one key of History's `meta` table.
//!
//! Only the address without userinfo, query or fragment, the model id and
//! the flags are written. No key ever reaches this value.

use macalla_core::history::HistoryStore;
use macalla_enhancers::endpoint::{global_learned, LearnedSnapshot, LearnedStore};

/// The `meta` key the snapshot is kept under.
const KEY: &str = "learned_endpoints";

/// Merge what a past run saved into this process. A missing, unreadable or
/// out-of-date value is ignored: it only costs one refused request again.
pub fn load(history: &dyn HistoryStore) {
    load_with(history, global_learned(), now_ms());
}

/// Write what this process knows, merged with what is already saved. Two
/// programs rarely undo each other: the read, merge and write are not one
/// atomic step, and a row lost to that costs one refused request. Nothing is written when
/// the value would not change. Errors are logged and dropped: by the time
/// this runs the text is already in front of the person.
pub fn save(history: &mut dyn HistoryStore) {
    let _ = save_with(history, global_learned(), now_ms());
}

fn load_with(history: &dyn HistoryStore, store: &LearnedStore, now_ms: u64) {
    let _ = read_into(history, store, now_ms);
}

/// What reading the saved value found.
enum Saved {
    /// No value saved.
    Absent,
    /// A value, merged in if it read as a snapshot; one that did not is safe
    /// to write over.
    Merged(String),
    /// The read itself failed, so what is there is unknown.
    Unknown,
}

fn read_into(history: &dyn HistoryStore, store: &LearnedStore, now_ms: u64) -> Saved {
    let saved = match history.setting(KEY) {
        Ok(Some(saved)) => saved,
        Ok(None) => return Saved::Absent,
        Err(e) => {
            tracing::debug!(error = %e, "learned endpoints: could not read the saved value");
            return Saved::Unknown;
        }
    };
    match LearnedSnapshot::from_json(&saved) {
        Some(snapshot) => store.import(&snapshot, now_ms),
        None => tracing::debug!("learned endpoints: ignoring an unreadable value"),
    }
    Saved::Merged(saved)
}

/// Whether a value was written.
fn save_with(history: &mut dyn HistoryStore, store: &LearnedStore, now_ms: u64) -> bool {
    let saved = match read_into(history, store, now_ms) {
        // Writing over a value that could not be read could undo what
        // another program saved.
        Saved::Unknown => return false,
        Saved::Absent => None,
        Saved::Merged(saved) => Some(saved),
    };
    let value = store.export().to_json();
    let nothing_learned = value == LearnedSnapshot::default().to_json();
    if saved.is_none() && nothing_learned {
        return false;
    }
    if saved.as_deref() == Some(value.as_str()) {
        return false;
    }
    if let Err(e) = history.set_setting(KEY, &value) {
        tracing::debug!(error = %e, "learned endpoints: could not save");
        return false;
    }
    true
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::SqliteHistory;
    use macalla_core::block::Document;
    use macalla_core::history::{Entry, NewEntry};

    const DAY: u64 = 24 * 60 * 60 * 1_000;
    const NOW: u64 = 100 * DAY;
    const CHAT: &str = "https://openrouter.ai/api/v1/chat/completions";
    const MODEL: &str = "z-ai/glm-5.3-flash";

    /// One saved row, as the text a past run wrote.
    fn row(url: &str, model: &str, floor: &str, learned_at: u64) -> String {
        format!(
            r#"{{"url":"{url}","model":"{model}","reasoning_floor":"{floor}","temperature_refused":false,"shape_refused":false,"reply_cap_refused":false,"learned_at_ms":{learned_at}}}"#
        )
    }

    fn saved(rows: &[String]) -> String {
        format!(r#"{{"entries":[{}]}}"#, rows.join(","))
    }

    fn store_with(rows: &[String]) -> LearnedStore {
        let store = LearnedStore::default();
        store.import(&LearnedSnapshot::from_json(&saved(rows)).unwrap(), NOW);
        store
    }

    fn stored(history: &SqliteHistory) -> Option<String> {
        history.setting(KEY).unwrap()
    }

    /// A history that only knows settings, and counts the writes.
    #[derive(Default)]
    struct Settings {
        value: Option<String>,
        read_fails: bool,
        writes: usize,
    }

    impl HistoryStore for Settings {
        fn record(&mut self, _: NewEntry) -> macalla_core::Result<i64> {
            unimplemented!()
        }
        fn list(&self, _: usize) -> macalla_core::Result<Vec<Entry>> {
            unimplemented!()
        }
        fn get(&self, _: i64) -> macalla_core::Result<Option<Entry>> {
            unimplemented!()
        }
        fn replace_document(&mut self, _: i64, _: u64, _: &Document) -> macalla_core::Result<bool> {
            unimplemented!()
        }
        fn delete(&mut self, _: i64) -> macalla_core::Result<()> {
            unimplemented!()
        }
        fn prune(&mut self, _: usize) -> macalla_core::Result<usize> {
            unimplemented!()
        }
        fn delete_older_than(&mut self, _: u64) -> macalla_core::Result<usize> {
            unimplemented!()
        }
        fn setting(&self, _: &str) -> macalla_core::Result<Option<String>> {
            if self.read_fails {
                return Err(macalla_core::Error::History("the file is locked".into()));
            }
            Ok(self.value.clone())
        }
        fn set_setting(&mut self, _: &str, value: &str) -> macalla_core::Result<()> {
            self.writes += 1;
            self.value = Some(value.into());
            Ok(())
        }
    }

    #[test]
    fn a_fresh_process_starts_where_the_last_one_ended() {
        let mut history = SqliteHistory::in_memory().unwrap();
        let before = store_with(&[row(CHAT, MODEL, "minimal", NOW - 1_000)]);
        save_with(&mut history, &before, NOW);

        let after = LearnedStore::default();
        load_with(&history, &after, NOW);
        assert_eq!(
            after.export().to_json(),
            saved(&[row(CHAT, MODEL, "minimal", NOW - 1_000)])
        );
    }

    #[test]
    fn no_credential_from_the_address_is_written() {
        let mut history = SqliteHistory::in_memory().unwrap();
        let url = "https://user:pass@host/v1/chat/completions?key=abc#frag";
        let store = store_with(&[row(url, "m", "low", NOW - 1)]);
        save_with(&mut history, &store, NOW);
        let value = stored(&history).expect("something was learned, so something is written");
        for secret in ["pass", "abc", "user", "frag"] {
            assert!(!value.contains(secret), "{secret} leaked into {value}");
        }
        assert!(
            value.contains("https://host/v1/chat/completions"),
            "{value}"
        );
    }

    #[test]
    fn a_bad_or_old_value_is_ignored() {
        let mut history = SqliteHistory::in_memory().unwrap();
        for junk in ["", "not json", "{}", r#"{"entries":{}}"#, "[1,2]"] {
            history.set_setting(KEY, junk).unwrap();
            let store = LearnedStore::default();
            load_with(&history, &store, NOW);
            assert_eq!(store.export().to_json(), saved(&[]), "{junk}");
        }
    }

    #[test]
    fn one_bad_entry_costs_only_itself() {
        let mut history = SqliteHistory::in_memory().unwrap();
        let value = saved(&[
            row(CHAT, MODEL, "low", NOW - 1),
            r#"{"url":7}"#.to_string(),
            row("https://b.test/x", "m", "sideways", NOW - 1),
        ]);
        history.set_setting(KEY, &value).unwrap();
        let store = LearnedStore::default();
        load_with(&history, &store, NOW);
        assert_eq!(
            store.export().to_json(),
            saved(&[row(CHAT, MODEL, "low", NOW - 1)])
        );
    }

    #[test]
    fn nothing_learned_writes_nothing() {
        let mut history = Settings::default();
        assert!(!save_with(&mut history, &LearnedStore::default(), NOW));
        assert_eq!(history.writes, 0);
    }

    #[test]
    fn saving_keeps_what_another_program_saved() {
        let mut history = SqliteHistory::in_memory().unwrap();
        let other = store_with(&[row(
            "https://a.test/v1/chat/completions",
            "m",
            "low",
            NOW - 5,
        )]);
        save_with(&mut history, &other, NOW);

        let mine = store_with(&[row(
            "https://b.test/v1/chat/completions",
            "m",
            "minimal",
            NOW - 5,
        )]);
        save_with(&mut history, &mine, NOW);

        let merged = LearnedStore::default();
        load_with(&history, &merged, NOW);
        let json = merged.export().to_json();
        assert!(json.contains("a.test") && json.contains("b.test"), "{json}");
    }

    #[test]
    fn saving_an_unchanged_value_writes_nothing() {
        let mut history = Settings::default();
        let store = store_with(&[row(CHAT, MODEL, "low", NOW - 1)]);
        assert!(save_with(&mut history, &store, NOW));
        assert!(!save_with(&mut history, &store, NOW + 10));
        assert_eq!(history.writes, 1);
    }

    #[test]
    fn a_failed_read_is_not_an_empty_file_and_nothing_is_written_over_it() {
        let mut history = Settings {
            value: Some(saved(&[row("https://a.test/x", "m", "low", NOW - 1)])),
            read_fails: true,
            ..Settings::default()
        };
        let store = store_with(&[row(CHAT, MODEL, "minimal", NOW - 1)]);
        assert!(!save_with(&mut history, &store, NOW));
        assert_eq!(history.writes, 0);
    }

    #[test]
    fn a_row_past_thirty_days_is_not_loaded_and_the_next_save_drops_it() {
        let mut history = Settings {
            value: Some(saved(&[
                row("https://old.test/x", "m", "low", NOW - 31 * DAY),
                row("https://new.test/x", "m", "low", NOW - 29 * DAY),
            ])),
            ..Settings::default()
        };
        let store = LearnedStore::default();
        load_with(&history, &store, NOW);
        let json = store.export().to_json();
        assert!(
            !json.contains("old.test") && json.contains("new.test"),
            "{json}"
        );

        assert!(save_with(&mut history, &store, NOW));
        let value = history.value.unwrap();
        assert!(
            !value.contains("old.test") && value.contains("new.test"),
            "{value}"
        );
    }
}
