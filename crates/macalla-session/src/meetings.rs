// SPDX-License-Identifier: MIT
//! The SQLite adapter for `macalla_core::meetings::MeetingStore`: the
//! meetings library's own database, `meetings.sqlite`, beside History's in
//! the app data folder. The apps choose the path; this crate never works out
//! a folder of its own.
//!
//! A separate file from History on purpose. History's retention rule erases
//! dictations; nothing here expires.
//!
//! The summary is stored as JSON in a shape this module owns ([`StoredPart`]
//! and its kin), not the core's types serialised directly, so a renamed
//! field in the core cannot make a kept meeting unreadable.

use macalla_core::meeting_search::{summary_text, MeetingMatch, MeetingQuery};
use macalla_core::meeting_summary::{
    ActionItem, DropCause, DroppedItem, NotesSent, PartLists, Point, Said, Section,
};
use macalla_core::meetings::{
    folder_name, trash_days_left, voice_name, ImportSource, Listing, Meeting, MeetingStore,
    NewMeeting, Origin, OwnerChange, Person, SummaryPart, Trashed, VoiceNamed, VoicesLost,
};
use macalla_core::summary::DropReason;
use macalla_core::vtt::Turn;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use crate::{Error, Result};

/// `AUTOINCREMENT` so a deleted meeting's id is never handed out again:
/// a summary that finishes after its meeting was deleted must find nothing,
/// not the next meeting. Turns go with their meeting (`ON DELETE CASCADE`).
const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS meetings (
        id            INTEGER PRIMARY KEY AUTOINCREMENT,
        started       INTEGER NOT NULL,
        ended         INTEGER,
        title         TEXT NOT NULL,
        origin        TEXT NOT NULL,
        file_name     TEXT,
        folder        TEXT,
        notes         TEXT NOT NULL DEFAULT '',
        summary_json  TEXT,
        cut_short     INTEGER NOT NULL DEFAULT 0,
        voices_lost   TEXT,
        import_source TEXT,
        import_hash   TEXT,
        deleted       INTEGER
    );
    CREATE TABLE IF NOT EXISTS turns (
        meeting_id  INTEGER NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
        idx         INTEGER NOT NULL,
        speaker     TEXT,
        start_ms    INTEGER NOT NULL,
        end_ms      INTEGER NOT NULL,
        text        TEXT NOT NULL,
        voice       INTEGER,
        PRIMARY KEY (meeting_id, idx)
    );
    CREATE TABLE IF NOT EXISTS voice_names (
        meeting_id  INTEGER NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
        voice       INTEGER NOT NULL,
        name        TEXT NOT NULL,
        PRIMARY KEY (meeting_id, voice)
    );
    CREATE TABLE IF NOT EXISTS meta (
        key   TEXT PRIMARY KEY,
        value TEXT
    );
";

/// 2 added `turns.voice`, the number of the voice that spoke the turn, NULL
/// where none was told apart (and for every turn kept at version 1). 3 added
/// the `voice_names` table, which `SCHEMA` creates where it is missing, so
/// a version 2 library needs no step of its own, only the stamp. 4 added
/// `meetings.deleted`, when the meeting went to the Trash (ms since the
/// epoch), NULL for a meeting in the library. 5 added `meetings.cut_short`,
/// 1 for a meeting Macalla closed on while it recorded, kept from what was
/// saved, 0 for every other and for every meeting kept before. 6 added
/// `meetings.voices_lost`, why the meeting's voices were not told apart to
/// its end (one of the `VOICES_*` codes), NULL for a meeting whose were, or
/// that had none to tell apart, and for every meeting kept before. 7 added
/// `meetings.import_source`, the app an imported transcript came from (one
/// of the `IMPORT_*` codes; the origin stays `file`), and
/// `meetings.import_hash`, the SHA-256 of the imported file's bytes, so the
/// same file brought in twice is found; both NULL for every other meeting.
///
/// A downgrade is not guarded: a build older than 4 does not know `deleted`,
/// so it lists meetings in the Trash as library meetings, and a meeting it
/// deletes is erased at once. A build older than 7 does not know
/// `import_source`, so it shows an imported meeting as a file meeting, which
/// is why an import is stored with origin `file`: every older build reads
/// any other origin as live.
const DB_VERSION: &str = "7";

const ORIGIN_LIVE: &str = "live";
const ORIGIN_FILE: &str = "file";

/// `meetings.import_source` as stored: stable codes, never renamed.
const IMPORT_OTTER: &str = "otter";

fn import_source_code(from: ImportSource) -> &'static str {
    match from {
        ImportSource::Otter => IMPORT_OTTER,
    }
}

/// A code this build does not know, from a newer one, reads as no source.
fn import_source_from(code: Option<&str>) -> Option<ImportSource> {
    match code? {
        IMPORT_OTTER => Some(ImportSource::Otter),
        _ => None,
    }
}

/// `meetings.voices_lost` as stored: stable codes, never renamed, so a
/// renamed variant in the core cannot change what a kept meeting says.
const VOICES_FELL_BEHIND: &str = "fell_behind";
const VOICES_SLOW_TO_FINISH: &str = "slow_to_finish";
const VOICES_FAILED: &str = "failed";

/// `why` as a kept meeting stores it in `meetings.voices_lost`: a stable
/// code, for anything that gives the reason to a program, such as the CLI's
/// JSON, so the two never disagree.
pub fn voices_lost_code(why: VoicesLost) -> &'static str {
    match why {
        VoicesLost::FellBehind => VOICES_FELL_BEHIND,
        VoicesLost::SlowToFinish => VOICES_SLOW_TO_FINISH,
        VoicesLost::Failed => VOICES_FAILED,
    }
}

/// A code this build does not know, from a newer one, reads as no notice:
/// the meeting is still read whole.
fn voices_lost_from(code: Option<&str>) -> Option<VoicesLost> {
    match code? {
        VOICES_FELL_BEHIND => Some(VoicesLost::FellBehind),
        VOICES_SLOW_TO_FINISH => Some(VoicesLost::SlowToFinish),
        VOICES_FAILED => Some(VoicesLost::Failed),
        _ => None,
    }
}

impl From<crate::live_meeting::SeparationDropped> for VoicesLost {
    fn from(why: crate::live_meeting::SeparationDropped) -> Self {
        use crate::live_meeting::SeparationDropped;
        match why {
            SeparationDropped::FellBehind => Self::FellBehind,
            SeparationDropped::SlowToFinish => Self::SlowToFinish,
            SeparationDropped::Failed | SeparationDropped::FailedBeforeAnyVoice => Self::Failed,
        }
    }
}

/// Whether a turn by `speaker` can have a voice: Others', and a recording's
/// turns, which have no speaker. A named speaker (You, or a person a file
/// names) is already told apart, so a voice is never put beside them.
pub fn can_take_voice(speaker: Option<&str>) -> bool {
    speaker.is_none_or(|name| name == crate::live_meeting::OTHERS)
}

fn sqlite_error(context: &str, e: rusqlite::Error) -> macalla_core::Error {
    macalla_core::Error::Meetings(format!("{context}: {e}"))
}

/// Which of a meeting's words a search reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fields {
    /// Title, notes, speakers, transcript and summary: the search box.
    All,
    /// Each line's words and speaker, and the name of its voice where the
    /// line can show one ([`can_take_voice`]).
    Transcript,
}

/// The meetings library, kept in a SQLite file (or in memory, for tests).
pub struct SqliteMeetings {
    conn: Connection,
}

/// A meeting brought in from another app's transcript, before
/// [`SqliteMeetings::keep_import`] keeps it: only what an import can have,
/// so no other kind of meeting is kept that way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewImport {
    /// The file's name, without its folder.
    pub name: String,
    pub from: ImportSource,
    /// Milliseconds since the Unix epoch.
    pub started_ms: u64,
    /// Trimmed when kept, as every title is.
    pub title: String,
}

/// Where a kept meeting is ([`SqliteMeetings::whereabouts`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Whereabouts {
    /// When it started, as it was kept.
    pub started_ms: u64,
    /// It is in the Trash, not the library.
    pub in_trash: bool,
}

impl SqliteMeetings {
    /// Open (or create) the library at `path`, creating its folder if needed.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    Error::from(macalla_core::Error::Meetings(format!(
                        "creating {}: {e}",
                        parent.display()
                    )))
                })?;
            }
        }
        let conn = Connection::open(path).map_err(|e| sqlite_error("opening the database", e))?;
        let store = Self::from_connection(conn)?;
        // An exit between a DELETE and its checkpoint leaves erased words in
        // the log; clear them now. Best effort: a library that can be read
        // stays open even if the log cannot be cleared.
        if let Err(error) = store.scrub() {
            tracing::warn!(%error, "the meetings library could not clear its write-ahead log on open");
        }
        Ok(store)
    }

    /// A library with no file behind it.
    pub fn in_memory() -> Result<Self> {
        let conn =
            Connection::open_in_memory().map_err(|e| sqlite_error("opening in memory", e))?;
        Self::from_connection(conn)
    }

    fn from_connection(conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(|e| sqlite_error("setting journal_mode", e))?;
        // A deleted meeting has to be gone from the bytes, as History's
        // dictations are; see `scrub`.
        conn.pragma_update(None, "secure_delete", "ON")
            .map_err(|e| sqlite_error("setting secure_delete", e))?;
        // Off by default in SQLite, and the cascade from a meeting to its
        // turns depends on it.
        conn.pragma_update(None, "foreign_keys", "ON")
            .map_err(|e| sqlite_error("setting foreign_keys", e))?;
        conn.execute_batch(SCHEMA)
            .map_err(|e| sqlite_error("creating the schema", e))?;
        Self::migrate(&conn)?;
        conn.execute(
            "INSERT INTO meta (key, value) VALUES ('db_version', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value
             WHERE CAST(meta.value AS INTEGER) < CAST(excluded.value AS INTEGER)",
            params![DB_VERSION],
        )
        .map_err(|e| sqlite_error("recording db_version", e))?;
        Ok(Self { conn })
    }

    /// Bring a library made by an older build up to `DB_VERSION`. `SCHEMA`
    /// only creates what is missing, so a `turns` table from version 1 is
    /// still there without its `voice` column; asking the table is more
    /// exact than trusting a version number a half-finished migration may
    /// have left behind.
    ///
    /// The checks and the ALTERs share one `BEGIN IMMEDIATE`, so a second
    /// process opening the same version 1 file waits, then finds the columns
    /// the first added. A "duplicate column name" error is still taken as
    /// success for that one column ([`add_column`]), as a backstop, so it
    /// never skips the steps after it.
    fn migrate(conn: &Connection) -> Result<()> {
        let step = |e: rusqlite::Error| Error::from(sqlite_error("upgrading the library", e));
        conn.execute_batch("BEGIN IMMEDIATE").map_err(step)?;
        let result = (|| -> std::result::Result<(), rusqlite::Error> {
            add_column(conn, "turns", "voice", "INTEGER")?;
            add_column(conn, "meetings", "deleted", "INTEGER")?;
            add_column(conn, "meetings", "cut_short", "INTEGER NOT NULL DEFAULT 0")?;
            add_column(conn, "meetings", "voices_lost", "TEXT")?;
            add_column(conn, "meetings", "import_source", "TEXT")?;
            add_column(conn, "meetings", "import_hash", "TEXT")?;
            // Only the Trash is in it, so a library with nothing trashed
            // keeps an empty index and a purge reads nothing.
            conn.execute(
                "CREATE INDEX IF NOT EXISTS meetings_deleted ON meetings(deleted)
                 WHERE deleted IS NOT NULL",
                [],
            )?;
            Ok(())
        })();
        match result {
            Ok(()) => conn.execute_batch("COMMIT").map_err(step),
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK");
                Err(step(e))
            }
        }
    }

    /// Fold the write-ahead log into the database and truncate it, so the
    /// copy of a deleted page WAL keeps is gone too.
    fn scrub(&self) -> macalla_core::Result<()> {
        self.conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .map_err(|e| sqlite_error("clearing the write-ahead log", e))
    }

    /// Where meeting `id` is, if it is kept at all: when it started, and
    /// whether it is in the Trash. `None` once it is erased for good, or if
    /// it never was. One read by id, for a caller asking about many.
    pub fn whereabouts(&self, id: i64) -> macalla_core::Result<Option<Whereabouts>> {
        self.conn
            .query_row(
                "SELECT started, deleted IS NOT NULL FROM meetings WHERE id = ?1",
                params![id],
                |row| {
                    Ok(Whereabouts {
                        started_ms: row.get::<_, i64>(0)? as u64,
                        in_trash: row.get(1)?,
                    })
                },
            )
            .optional()
            .map_err(|e| sqlite_error("finding a meeting", e))
    }

    /// [`imported`] on the store, for tests. Production asks only inside
    /// [`SqliteMeetings::keep_import`]'s transaction.
    #[cfg(test)]
    fn imported(&self, hash: &str) -> macalla_core::Result<Option<i64>> {
        imported(&self.conn, hash).map_err(|e| sqlite_error("finding an import", e))
    }

    /// Keep an imported meeting whole, in one transaction: the meeting, its
    /// `turns` (no voice on any), its end and the `hash` of its file, or
    /// nothing at all. When a meeting in the library already has `hash`,
    /// nothing is written and that meeting is the answer. The check is in
    /// the same transaction, taken for writing at once, so two imports of
    /// one file cannot both be kept.
    pub fn keep_import(
        &mut self,
        meeting: NewImport,
        turns: &[Turn],
        ended_ms: u64,
        hash: &str,
    ) -> macalla_core::Result<crate::import::Imported> {
        use crate::import::Imported;
        let error = |e| sqlite_error("keeping an import", e);
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(error)?;
        if let Some(id) = imported(&tx, hash).map_err(error)? {
            return Ok(Imported::AlreadyThere(id));
        }
        tx.execute(
            "INSERT INTO meetings (started, ended, title, origin, file_name, folder, cut_short,
                                   voices_lost, import_source, import_hash)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                meeting.started_ms as i64,
                ended_ms as i64,
                meeting.title.trim(),
                ORIGIN_FILE,
                meeting.name,
                None::<String>,
                false,
                None::<String>,
                import_source_code(meeting.from),
                hash,
            ],
        )
        .map_err(error)?;
        let id = tx.last_insert_rowid();
        {
            let mut insert = tx
                .prepare(
                    "INSERT INTO turns (meeting_id, idx, speaker, start_ms, end_ms, text, voice)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
                )
                .map_err(error)?;
            for (idx, turn) in turns.iter().enumerate() {
                insert
                    .execute(params![
                        id,
                        idx as i64,
                        turn.speaker,
                        turn.start_ms as i64,
                        turn.end_ms as i64,
                        turn.text,
                    ])
                    .map_err(error)?;
            }
        }
        tx.commit().map_err(error)?;
        Ok(Imported::Kept(id))
    }

    /// Every meeting newest first, with no `people` yet: reading them is a
    /// query a meeting, which a search does only for the meetings it keeps.
    fn listings(&self) -> macalla_core::Result<Vec<Listing>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, started, ended, title, origin, file_name, folder,
                        summary_json IS NOT NULL, cut_short, voices_lost, import_source
                 FROM meetings WHERE deleted IS NULL ORDER BY started DESC, id DESC",
            )
            .map_err(|e| sqlite_error("listing meetings", e))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(Listing {
                    id: row.get(0)?,
                    started_ms: row.get::<_, i64>(1)? as u64,
                    ended_ms: row.get::<_, Option<i64>>(2)?.map(|t| t as u64),
                    title: row.get(3)?,
                    origin: origin_from(&row.get::<_, String>(4)?, row.get(5)?, row.get(10)?),
                    folder: row.get(6)?,
                    people: Vec::new(),
                    has_summary: row.get(7)?,
                    cut_short: row.get(8)?,
                    voices_lost: voices_lost_from(row.get::<_, Option<String>>(9)?.as_deref()),
                })
            })
            .map_err(|e| sqlite_error("listing meetings", e))?;
        rows.collect::<std::result::Result<_, _>>()
            .map_err(|e| sqlite_error("listing meetings", e))
    }

    /// The ids of the meetings `query` finds in their transcripts alone:
    /// each line's words and its speaker, and the name of its voice where the
    /// line can show one ([`can_take_voice`]). A
    /// title, notes or a summary do not count, and nobody's names are read
    /// for the listings. For Ask across meetings, whose lines are all that is
    /// sent; the search box uses [`MeetingStore::search`].
    pub fn transcript_search_ids(
        &self,
        query: &MeetingQuery,
        utc_offset_minutes: i32,
    ) -> macalla_core::Result<Vec<i64>> {
        Ok(self
            .matching_in(query, utc_offset_minutes, Fields::Transcript)?
            .into_iter()
            .map(|listing| listing.id)
            .collect())
    }

    /// The listings `query` finds, with no `people`.
    fn matching(
        &self,
        query: &MeetingQuery,
        utc_offset_minutes: i32,
    ) -> macalla_core::Result<Vec<Listing>> {
        self.matching_in(query, utc_offset_minutes, Fields::All)
    }

    /// [`Self::matching`], reading the words of `fields`.
    fn matching_in(
        &self,
        query: &MeetingQuery,
        utc_offset_minutes: i32,
        fields: Fields,
    ) -> macalla_core::Result<Vec<Listing>> {
        // The day and the length are in the listing; only a meeting that
        // passes them has its words read.
        let mut listings = self.listings()?;
        listings.retain(|l| query.matches_listing(l, utc_offset_minutes));
        if !(query.words.is_empty() && query.speakers.is_empty() && query.with.is_empty()) {
            self.keep_matching_words(query, &mut listings, fields)?;
        }
        Ok(listings)
    }

    /// Keep the `listings` whose words `query` finds, reading all of the
    /// words in a few streamed queries rather than a meeting at a time.
    fn keep_matching_words(
        &self,
        query: &MeetingQuery,
        listings: &mut Vec<Listing>,
        fields: Fields,
    ) -> macalla_core::Result<()> {
        let everything = fields == Fields::All;
        let error = |e| sqlite_error("searching meetings", e);
        let from_sql = |e: rusqlite::types::FromSqlError| error(rusqlite::Error::from(e));
        let mut reading: HashMap<i64, MeetingMatch<'_>> = HashMap::new();
        for listing in listings.iter() {
            let mut m = query.matcher();
            if everything {
                m.field(&listing.title);
            }
            reading.insert(listing.id, m);
        }
        // Everything is read in a few streamed queries, not one meeting at a
        // time: notes, the names given to voices, then every turn in order.
        if everything {
            let mut stmt = self
                .conn
                .prepare("SELECT id, notes FROM meetings")
                .map_err(error)?;
            let mut rows = stmt.query([]).map_err(error)?;
            while let Some(row) = rows.next().map_err(error)? {
                if let Some(m) = reading.get_mut(&row.get::<_, i64>(0).map_err(error)?) {
                    m.field(&row.get::<_, String>(1).map_err(error)?);
                }
            }
        }
        let mut stmt = self
            .conn
            .prepare("SELECT meeting_id, voice, name FROM voice_names")
            .map_err(error)?;
        let mut rows = stmt.query([]).map_err(error)?;
        // A transcript search counts a name only on a line that can show it,
        // so there the names wait for the lines.
        let mut line_names: HashMap<(i64, i64), String> = HashMap::new();
        while let Some(row) = rows.next().map_err(error)? {
            let id = row.get::<_, i64>(0).map_err(error)?;
            if let Some(m) = reading.get_mut(&id) {
                let name = row.get::<_, String>(2).map_err(error)?;
                if everything {
                    m.speaker(&name);
                } else {
                    line_names.insert((id, row.get(1).map_err(error)?), name);
                }
            }
        }
        // Then turns, one prepared query a meeting still unmatched, streamed
        // in order and left as soon as it matches. Text is borrowed from the
        // row, not copied.
        let mut stmt = self
            .conn
            .prepare("SELECT speaker, text, voice FROM turns WHERE meeting_id = ?1 ORDER BY idx")
            .map_err(error)?;
        for listing in listings.iter() {
            let Some(m) = reading.get_mut(&listing.id) else {
                continue;
            };
            let mut rows = stmt.query(params![listing.id]).map_err(error)?;
            while !m.matched() {
                let Some(row) = rows.next().map_err(error)? else {
                    break;
                };
                let speaker = row.get_ref(0).map_err(error)?;
                let speaker = speaker.as_str_or_null().map_err(from_sql)?;
                if let Some(speaker) = speaker {
                    m.speaker(speaker);
                }
                let voice: Option<i64> = row.get(2).map_err(error)?;
                if let Some(name) = voice
                    .filter(|_| can_take_voice(speaker))
                    .and_then(|voice| line_names.get(&(listing.id, voice)))
                {
                    m.speaker(name);
                }
                let text = row.get_ref(1).map_err(error)?.as_str().map_err(from_sql)?;
                m.field(text);
            }
        }
        // A summary is read only for a meeting still missing a word, and one
        // that cannot be read is left out of the search, not the search.
        for listing in listings.iter().filter(|_| everything) {
            let Some(m) = reading.get_mut(&listing.id) else {
                continue;
            };
            if m.words_found() {
                continue;
            }
            let json = self
                .conn
                .query_row(
                    "SELECT summary_json FROM meetings WHERE id = ?1",
                    params![listing.id],
                    |row| row.get::<_, Option<String>>(0),
                )
                .map_err(error)?;
            let Some(json) = json else { continue };
            match serde_json::from_str::<Vec<StoredPart>>(&json) {
                Ok(parts) => {
                    for part in parts.into_iter().map(StoredPart::into_part) {
                        if let Some(lists) = &part.lists {
                            summary_text(lists, &mut |t| m.field(t));
                        }
                    }
                }
                Err(e) => tracing::warn!(
                    meeting = listing.id,
                    error = %e,
                    "a meeting's summary could not be read, so search skips it"
                ),
            }
        }
        listings.retain(|l| reading.get(&l.id).is_some_and(MeetingMatch::matched));
        Ok(())
    }

    /// Erase the meetings in the Trash deleted at or before `cutoff`, and
    /// scrub once if any went.
    fn erase_trashed(&self, context: &str, cutoff: i64) -> macalla_core::Result<usize> {
        let removed = self
            .conn
            .execute(
                "DELETE FROM meetings WHERE deleted IS NOT NULL AND deleted <= ?1",
                params![cutoff],
            )
            .map_err(|e| sqlite_error(context, e))?;
        if removed > 0 {
            self.scrub()?;
        }
        Ok(removed)
    }

    fn exists(&self, id: i64) -> macalla_core::Result<bool> {
        self.conn
            .query_row("SELECT 1 FROM meetings WHERE id = ?1", params![id], |_| {
                Ok(())
            })
            .optional()
            .map(|row| row.is_some())
            .map_err(|e| sqlite_error("finding a meeting", e))
    }

    fn update(
        &self,
        context: &str,
        sql: &str,
        args: impl rusqlite::Params,
    ) -> macalla_core::Result<bool> {
        self.conn
            .execute(sql, args)
            .map(|changed| changed > 0)
            .map_err(|e| sqlite_error(context, e))
    }

    fn turns(&self, id: i64) -> macalla_core::Result<(Vec<Turn>, Vec<Option<u8>>)> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT speaker, start_ms, end_ms, text, voice FROM turns
                 WHERE meeting_id = ?1 ORDER BY idx",
            )
            .map_err(|e| sqlite_error("reading turns", e))?;
        let rows = stmt
            .query_map(params![id], |row| {
                Ok((
                    Turn {
                        speaker: row.get(0)?,
                        start_ms: row.get::<_, i64>(1)? as u64,
                        end_ms: row.get::<_, i64>(2)? as u64,
                        text: row.get(3)?,
                    },
                    // A number that is not a voice (a hand-edited file) reads
                    // as no voice rather than failing the meeting.
                    row.get::<_, Option<i64>>(4)?
                        .and_then(|v| u8::try_from(v).ok()),
                ))
            })
            .map_err(|e| sqlite_error("reading turns", e))?;
        let pairs: Vec<(Turn, Option<u8>)> = rows
            .collect::<std::result::Result<_, _>>()
            .map_err(|e| sqlite_error("reading turns", e))?;
        Ok(pairs.into_iter().unzip())
    }

    /// Give turn `index` of meeting `id` the voice `choose` picks from the
    /// voices some turn has, or an error saying why not. `Ok(None)` is a
    /// meeting that is not there; otherwise the pick, `None` for no voice.
    fn give_turn_voice(
        &mut self,
        id: i64,
        index: usize,
        choose: impl FnOnce(&[u8]) -> std::result::Result<Option<u8>, &'static str>,
    ) -> macalla_core::Result<Option<Option<u8>>> {
        let mut given = None;
        let found = self.change_voices(id, "changing a speaker", |tx| {
            let refuse =
                |why: &str| macalla_core::Error::Meetings(format!("changing a speaker: {why}"));
            let speaker: Option<Option<String>> = tx
                .query_row(
                    "SELECT speaker FROM turns WHERE meeting_id = ?1 AND idx = ?2",
                    params![id, index as i64],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|e| sqlite_error("changing a speaker", e))?;
            let Some(speaker) = speaker else {
                return Err(refuse("there is no such line"));
            };
            if !can_take_voice(speaker.as_deref()) {
                return Err(refuse("that line's speaker is already known"));
            }
            let voice = choose(&Self::voices_in_use(tx, id)?).map_err(refuse)?;
            tx.execute(
                "UPDATE turns SET voice = ?3 WHERE meeting_id = ?1 AND idx = ?2",
                params![id, index as i64, voice],
            )
            .map_err(|e| sqlite_error("changing a speaker", e))?;
            given = Some(voice);
            Ok(())
        })?;
        Ok(found.then_some(given).flatten())
    }

    /// Who spoke in meeting `id`, each once, in the order they first spoke. A
    /// turn that can have a voice and has one is that voice (with its name,
    /// if given); any other is its speaker. A voice is listed once; which
    /// voices are one person by their shown name is the app's to say.
    fn people(&self, id: i64) -> macalla_core::Result<Vec<Person>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT speaker, voice FROM turns WHERE meeting_id = ?1
                 AND (speaker IS NOT NULL OR voice IS NOT NULL) ORDER BY idx",
            )
            .map_err(|e| sqlite_error("reading people", e))?;
        let rows = stmt
            .query_map(params![id], |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, Option<i64>>(1)?,
                ))
            })
            .map_err(|e| sqlite_error("reading people", e))?;
        let turns: Vec<(Option<String>, Option<i64>)> = rows
            .collect::<std::result::Result<_, _>>()
            .map_err(|e| sqlite_error("reading people", e))?;
        let names = self.voice_names(id)?;
        let mut people: Vec<Person> = Vec::new();
        for (speaker, voice) in turns {
            let voice = voice
                .and_then(|v| u8::try_from(v).ok())
                .filter(|_| can_take_voice(speaker.as_deref()));
            let person = match (voice, speaker) {
                (Some(voice), _) => Person::Voice {
                    voice,
                    name: names.get(&voice).cloned(),
                },
                (None, Some(speaker)) => Person::Speaker(speaker),
                (None, None) => continue,
            };
            if !people.contains(&person) {
                people.push(person);
            }
        }
        Ok(people)
    }

    /// The voices some turn of meeting `id` has.
    fn voices_in_use(conn: &Connection, id: i64) -> macalla_core::Result<Vec<u8>> {
        let mut stmt = conn
            .prepare("SELECT DISTINCT voice FROM turns WHERE meeting_id = ?1 AND voice IS NOT NULL")
            .map_err(|e| sqlite_error("reading voices", e))?;
        let rows = stmt
            .query_map(params![id], |row| row.get::<_, i64>(0))
            .map_err(|e| sqlite_error("reading voices", e))?;
        let all: Vec<i64> = rows
            .collect::<std::result::Result<_, _>>()
            .map_err(|e| sqlite_error("reading voices", e))?;
        Ok(all
            .into_iter()
            .filter_map(|v| u8::try_from(v).ok())
            .collect())
    }

    /// Drop the names of voices no turn of meeting `id` has any more, so a
    /// name never waits for a later voice with the same number.
    fn prune_voice_names(conn: &Connection, id: i64) -> macalla_core::Result<()> {
        conn.execute(
            "DELETE FROM voice_names WHERE meeting_id = ?1 AND voice NOT IN
             (SELECT voice FROM turns WHERE meeting_id = ?1 AND voice IS NOT NULL)",
            params![id],
        )
        .map(|_| ())
        .map_err(|e| sqlite_error("dropping names", e))
    }

    fn voice_names(&self, id: i64) -> macalla_core::Result<BTreeMap<u8, String>> {
        Self::names_in(&self.conn, id)
    }

    fn names_in(conn: &Connection, id: i64) -> macalla_core::Result<BTreeMap<u8, String>> {
        let mut stmt = conn
            .prepare("SELECT voice, name FROM voice_names WHERE meeting_id = ?1")
            .map_err(|e| sqlite_error("reading names", e))?;
        let rows = stmt
            .query_map(params![id], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|e| sqlite_error("reading names", e))?;
        let all: Vec<(i64, String)> = rows
            .collect::<std::result::Result<_, _>>()
            .map_err(|e| sqlite_error("reading names", e))?;
        Ok(all
            .into_iter()
            .filter_map(|(v, name)| Some((u8::try_from(v).ok()?, name)))
            .collect())
    }

    /// Run `change` in one transaction on a meeting that is there; `false`
    /// when it is not. An error rolls everything back; a meeting that has not
    /// ended is one (who spoke is edited once it has).
    fn change_voices(
        &mut self,
        id: i64,
        context: &str,
        change: impl FnOnce(&rusqlite::Transaction<'_>) -> macalla_core::Result<()>,
    ) -> macalla_core::Result<bool> {
        if !self.exists(id)? {
            return Ok(false);
        }
        let tx = self
            .conn
            .transaction()
            .map_err(|e| sqlite_error(context, e))?;
        let ended: Option<i64> = tx
            .query_row(
                "SELECT ended FROM meetings WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .map_err(|e| sqlite_error(context, e))?;
        if ended.is_none() {
            return Err(macalla_core::Error::Meetings(format!(
                "{context}: the meeting has not ended"
            )));
        }
        change(&tx)?;
        Self::prune_voice_names(&tx, id)?;
        tx.commit().map_err(|e| sqlite_error(context, e))?;
        Ok(true)
    }

    /// [`MeetingStore::replace_turns`] and [`MeetingStore::set_voices_lost`]
    /// as one write: the turns, their voices and why the voices were lost
    /// all land, or none does.
    pub fn replace_turns_noting(
        &mut self,
        id: i64,
        turns: &[Turn],
        voices: &[Option<u8>],
        why: Option<VoicesLost>,
    ) -> macalla_core::Result<bool> {
        self.write_turns(id, turns, voices, true, Some(why))
    }

    /// Write `turns` after the meeting's last kept turn, or in place of every
    /// turn when `replace`, in one transaction; with `noting`, set why the
    /// voices were lost (or clear it) in the same one.
    fn write_turns(
        &mut self,
        id: i64,
        turns: &[Turn],
        voices: &[Option<u8>],
        replace: bool,
        noting: Option<Option<VoicesLost>>,
    ) -> macalla_core::Result<bool> {
        if !self.exists(id)? {
            return Ok(false);
        }
        // Never misalign: voices that are not one per turn are not kept.
        let voices: &[Option<u8>] = if voices.is_empty() || voices.len() == turns.len() {
            voices
        } else {
            tracing::warn!(
                turns = turns.len(),
                voices = voices.len(),
                "voices do not match the turns; keeping none"
            );
            &[]
        };
        let tx = self
            .conn
            .transaction()
            .map_err(|e| sqlite_error("starting a write", e))?;
        if replace {
            tx.execute("DELETE FROM turns WHERE meeting_id = ?1", params![id])
                .map_err(|e| sqlite_error("clearing turns", e))?;
        }
        let next: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(idx) + 1, 0) FROM turns WHERE meeting_id = ?1",
                params![id],
                |row| row.get(0),
            )
            .map_err(|e| sqlite_error("counting turns", e))?;
        {
            let mut insert = tx
                .prepare(
                    "INSERT INTO turns (meeting_id, idx, speaker, start_ms, end_ms, text, voice)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                )
                .map_err(|e| sqlite_error("writing turns", e))?;
            for (offset, turn) in turns.iter().enumerate() {
                insert
                    .execute(params![
                        id,
                        next + offset as i64,
                        turn.speaker,
                        turn.start_ms as i64,
                        turn.end_ms as i64,
                        turn.text,
                        voices.get(offset).copied().flatten(),
                    ])
                    .map_err(|e| sqlite_error("writing turns", e))?;
            }
        }
        if replace {
            Self::prune_voice_names(&tx, id)?;
        }
        if let Some(why) = noting {
            tx.execute(
                "UPDATE meetings SET voices_lost = ?2 WHERE id = ?1",
                params![id, why.map(voices_lost_code)],
            )
            .map_err(|e| sqlite_error("keeping why the voices were lost", e))?;
        }
        tx.commit().map_err(|e| sqlite_error("writing turns", e))?;
        if replace {
            self.scrub()?;
        }
        Ok(true)
    }
}

/// The meeting in the library imported from a file whose bytes hash to
/// `hash`, if one is: not one in the Trash, and not one erased. The oldest,
/// when a restore left two.
fn imported(conn: &Connection, hash: &str) -> rusqlite::Result<Option<i64>> {
    conn.query_row(
        "SELECT id FROM meetings WHERE import_hash = ?1 AND deleted IS NULL
         ORDER BY id LIMIT 1",
        params![hash],
        |row| row.get(0),
    )
    .optional()
}

/// Add `table.column` if the table lacks it. A "duplicate column name" error
/// from another process that got there first counts as added.
fn add_column(
    conn: &Connection,
    table: &str,
    column: &str,
    kind: &str,
) -> std::result::Result<(), rusqlite::Error> {
    let has: bool = conn.query_row(
        "SELECT COUNT(*) > 0 FROM pragma_table_info(?1) WHERE name = ?2",
        params![table, column],
        |row| row.get(0),
    )?;
    if has {
        return Ok(());
    }
    match conn.execute(
        &format!("ALTER TABLE {table} ADD COLUMN {column} {kind}"),
        [],
    ) {
        Err(rusqlite::Error::SqliteFailure(_, Some(msg)))
            if msg.contains("duplicate column name") =>
        {
            Ok(())
        }
        other => other.map(|_| ()),
    }
}

/// Keep a meeting whole or not at all: create it, give it `turns` and `voices`
/// and its end, and if any step after the first fails erase what was made
/// (for good, not into the Trash) and return the failure, so a part kept
/// without the rest is never left to be made again at every try.
pub fn keep_whole<S: MeetingStore>(
    store: &mut S,
    meeting: NewMeeting,
    turns: &[Turn],
    voices: &[Option<u8>],
    ended_ms: u64,
) -> macalla_core::Result<i64> {
    let id = store.create(meeting)?;
    let rest = store
        .append_turns(id, turns, voices)
        .and_then(|_| store.finish(id, ended_ms));
    if let Err(error) = rest {
        if let Err(cleanup) = store.delete_forever(id) {
            tracing::warn!(error = %cleanup, "the meetings library could not remove a meeting it kept only part of");
        }
        return Err(error);
    }
    Ok(id)
}

/// An import from an app this build does not know is still a file the
/// person brought in, so it reads as one: no source, never an error.
fn origin_from(kind: &str, file_name: Option<String>, import_source: Option<String>) -> Origin {
    match (kind, file_name) {
        (ORIGIN_FILE, Some(name)) => match import_source_from(import_source.as_deref()) {
            Some(from) => Origin::Import { name, from },
            None => Origin::File { name },
        },
        _ => Origin::Live,
    }
}

impl MeetingStore for SqliteMeetings {
    fn create(&mut self, meeting: NewMeeting) -> macalla_core::Result<i64> {
        let (kind, file_name, import_source) = match &meeting.origin {
            Origin::Live => (ORIGIN_LIVE, None, None),
            Origin::File { name } => (ORIGIN_FILE, Some(name.as_str()), None),
            Origin::Import { name, from } => (
                ORIGIN_FILE,
                Some(name.as_str()),
                Some(import_source_code(*from)),
            ),
        };
        self.conn
            .execute(
                "INSERT INTO meetings (started, title, origin, file_name, folder, cut_short,
                                       voices_lost, import_source)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    meeting.started_ms as i64,
                    meeting.title.trim(),
                    kind,
                    file_name,
                    folder_name(meeting.folder.as_deref()),
                    meeting.cut_short,
                    meeting.voices_lost.map(voices_lost_code),
                    import_source,
                ],
            )
            .map_err(|e| sqlite_error("keeping a meeting", e))?;
        Ok(self.conn.last_insert_rowid())
    }

    fn list(&self) -> macalla_core::Result<Vec<Listing>> {
        let mut listings = self.listings()?;
        for listing in &mut listings {
            listing.people = self.people(listing.id)?;
        }
        Ok(listings)
    }

    fn folders(&self) -> macalla_core::Result<Vec<(i64, String)>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, folder FROM meetings
                 WHERE folder IS NOT NULL AND deleted IS NULL
                 ORDER BY started DESC, id DESC",
            )
            .map_err(|e| sqlite_error("listing folders", e))?;
        let rows = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(|e| sqlite_error("listing folders", e))?;
        rows.collect::<std::result::Result<_, _>>()
            .map_err(|e| sqlite_error("listing folders", e))
    }

    fn search(
        &self,
        query: &MeetingQuery,
        utc_offset_minutes: i32,
    ) -> macalla_core::Result<Vec<Listing>> {
        let mut listings = self.matching(query, utc_offset_minutes)?;
        for listing in &mut listings {
            listing.people = self.people(listing.id)?;
        }
        Ok(listings)
    }

    fn get(&self, id: i64) -> macalla_core::Result<Option<Meeting>> {
        let row = self
            .conn
            .query_row(
                "SELECT started, ended, title, origin, file_name, folder, notes, summary_json,
                        cut_short, voices_lost, import_source
                 FROM meetings WHERE id = ?1 AND deleted IS NULL",
                params![id],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)? as u64,
                        row.get::<_, Option<i64>>(1)?.map(|t| t as u64),
                        row.get::<_, String>(2)?,
                        origin_from(&row.get::<_, String>(3)?, row.get(4)?, row.get(10)?),
                        row.get::<_, Option<String>>(5)?,
                        row.get::<_, String>(6)?,
                        row.get::<_, Option<String>>(7)?,
                        row.get::<_, bool>(8)?,
                        voices_lost_from(row.get::<_, Option<String>>(9)?.as_deref()),
                    ))
                },
            )
            .optional()
            .map_err(|e| sqlite_error("reading a meeting", e))?;
        let Some((
            started_ms,
            ended_ms,
            title,
            origin,
            folder,
            notes,
            summary_json,
            cut_short,
            voices_lost,
        )) = row
        else {
            return Ok(None);
        };
        let (turns, voices) = self.turns(id)?;
        let summary = summary_json
            .map(|json| {
                serde_json::from_str::<Vec<StoredPart>>(&json)
                    .map(|parts| parts.into_iter().map(StoredPart::into_part).collect())
                    .map_err(|e| macalla_core::Error::Meetings(format!("reading a summary: {e}")))
            })
            .transpose()?;
        Ok(Some(Meeting {
            id,
            started_ms,
            ended_ms,
            title,
            origin,
            folder,
            turns,
            voices,
            voice_names: self.voice_names(id)?,
            notes,
            summary,
            cut_short,
            voices_lost,
        }))
    }

    fn append_turns(
        &mut self,
        id: i64,
        turns: &[Turn],
        voices: &[Option<u8>],
    ) -> macalla_core::Result<bool> {
        self.write_turns(id, turns, voices, false, None)
    }

    fn replace_turns(
        &mut self,
        id: i64,
        turns: &[Turn],
        voices: &[Option<u8>],
    ) -> macalla_core::Result<bool> {
        self.write_turns(id, turns, voices, true, None)
    }

    fn name_voice(
        &mut self,
        id: i64,
        voice: u8,
        name: Option<&str>,
        default_label: &dyn Fn(u8) -> String,
        reserved: &[&str],
    ) -> macalla_core::Result<Option<VoiceNamed>> {
        let same = |a: &str, b: &str| a.to_lowercase() == b.to_lowercase();
        let asked = name.and_then(voice_name);
        let mut outcome = None;
        let found = self.change_voices(id, "naming a speaker", |tx| {
            let in_use = Self::voices_in_use(tx, id)?;
            if !in_use.contains(&voice) {
                return Err(macalla_core::Error::Meetings(format!(
                    "naming a speaker: the meeting has no voice {voice}"
                )));
            }
            let names = Self::names_in(tx, id)?;
            let label = |v: u8| names.get(&v).cloned().unwrap_or_else(|| default_label(v));
            let old = label(voice);
            // Another kind of speaker's name: You, Others, a file's person.
            let mut speakers = tx
                .prepare("SELECT DISTINCT speaker FROM turns WHERE meeting_id = ?1 AND speaker IS NOT NULL")
                .map_err(|e| sqlite_error("naming a speaker", e))?;
            let taken: Vec<String> = speakers
                .query_map(params![id], |row| row.get(0))
                .map_err(|e| sqlite_error("naming a speaker", e))?
                .collect::<std::result::Result<_, _>>()
                .map_err(|e| sqlite_error("naming a speaker", e))?;
            if let Some(asked) = &asked {
                let key = asked.split_whitespace().collect::<Vec<_>>().join(" ");
                if reserved.iter().any(|r| same(r, &key)) || taken.iter().any(|t| same(t, &key)) {
                    outcome = Some(VoiceNamed::Reserved);
                    return Ok(());
                }
            }
            // Its own number is no name at all.
            let own = default_label(voice);
            let new = asked.filter(|n| !same(n, &own));
            let target = new.clone().unwrap_or(own);
            let twin = in_use
                .iter()
                .copied()
                .find(|other| *other != voice && same(&label(*other), &target));
            let write = |e| sqlite_error("naming a speaker", e);
            outcome = Some(match (twin, new) {
                (Some(other), _) => {
                    tx.execute(
                        "UPDATE turns SET voice = ?3 WHERE meeting_id = ?1 AND voice = ?2",
                        params![id, voice, other],
                    )
                    .map_err(write)?;
                    VoiceNamed::Merged {
                        old,
                        into: label(other),
                    }
                }
                (None, Some(name)) => {
                    tx.execute(
                        "INSERT INTO voice_names (meeting_id, voice, name) VALUES (?1, ?2, ?3)
                         ON CONFLICT(meeting_id, voice) DO UPDATE SET name = excluded.name",
                        params![id, voice, name],
                    )
                    .map_err(write)?;
                    VoiceNamed::Renamed { old, name }
                }
                (None, None) => {
                    tx.execute(
                        "DELETE FROM voice_names WHERE meeting_id = ?1 AND voice = ?2",
                        params![id, voice],
                    )
                    .map_err(write)?;
                    VoiceNamed::Cleared {
                        old,
                        label: target,
                    }
                }
            });
            Ok(())
        })?;
        Ok(found.then_some(outcome).flatten())
    }

    fn set_turn_text(&mut self, id: i64, index: usize, text: &str) -> macalla_core::Result<bool> {
        if !self.exists(id)? {
            return Ok(false);
        }
        let changed = self
            .conn
            .execute(
                "UPDATE turns SET text = ?3 WHERE meeting_id = ?1 AND idx = ?2",
                params![id, index as i64, text],
            )
            .map_err(|e| sqlite_error("correcting a turn", e))?;
        if changed == 0 {
            return Err(macalla_core::Error::Meetings(
                "correcting a turn: there is no such turn".into(),
            ));
        }
        self.scrub()?;
        Ok(true)
    }

    fn set_turn_voice(
        &mut self,
        id: i64,
        index: usize,
        voice: Option<u8>,
    ) -> macalla_core::Result<bool> {
        self.give_turn_voice(id, index, |in_use| {
            if let Some(voice) = voice {
                if !in_use.contains(&voice) {
                    return Err("the meeting has no such speaker");
                }
            }
            Ok(voice)
        })
        .map(|given| given.is_some())
    }

    fn set_turn_new_voice(&mut self, id: i64, index: usize) -> macalla_core::Result<Option<u8>> {
        self.give_turn_voice(id, index, |in_use| {
            match in_use
                .iter()
                .max()
                .map_or(Some(1), |top| top.checked_add(1))
            {
                Some(fresh) => Ok(Some(fresh)),
                None => Err("the meeting has no more speakers to give"),
            }
        })
        .map(Option::flatten)
    }

    fn finish(&mut self, id: i64, ended_ms: u64) -> macalla_core::Result<bool> {
        self.update(
            "recording the end",
            "UPDATE meetings SET ended = ?2 WHERE id = ?1",
            params![id, ended_ms as i64],
        )
    }

    fn set_voices_lost(&mut self, id: i64, why: Option<VoicesLost>) -> macalla_core::Result<bool> {
        self.update(
            "keeping why the voices were lost",
            "UPDATE meetings SET voices_lost = ?2 WHERE id = ?1",
            params![id, why.map(voices_lost_code)],
        )
    }

    fn set_notes(&mut self, id: i64, notes: &str) -> macalla_core::Result<bool> {
        self.update(
            "keeping notes",
            "UPDATE meetings SET notes = ?2 WHERE id = ?1",
            params![id, notes],
        )
    }

    fn set_summary(&mut self, id: i64, parts: &[SummaryPart]) -> macalla_core::Result<bool> {
        let stored: Vec<StoredPart> = parts.iter().map(StoredPart::from_part).collect();
        let json = serde_json::to_string(&stored)
            .map_err(|e| macalla_core::Error::Meetings(format!("writing a summary: {e}")))?;
        self.update(
            "keeping a summary",
            "UPDATE meetings SET summary_json = ?2 WHERE id = ?1",
            params![id, json],
        )
    }

    fn set_action_owner(
        &mut self,
        id: i64,
        part: usize,
        item: usize,
        quote: &str,
        owner: Option<&str>,
        choices: &[&str],
    ) -> macalla_core::Result<Option<OwnerChange>> {
        let error = |e| sqlite_error("changing an owner", e);
        let row = self
            .conn
            .query_row(
                "SELECT summary_json FROM meetings WHERE id = ?1",
                params![id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()
            .map_err(error)?;
        let Some(json) = row else {
            return Ok(None);
        };
        // Edited as stored, so nothing else of the summary is read into the
        // core's types and written back.
        let mut parts: Vec<StoredPart> = match json {
            Some(json) => serde_json::from_str(&json)
                .map_err(|e| macalla_core::Error::Meetings(format!("reading a summary: {e}")))?,
            None => Vec::new(),
        };
        let Some(action) = parts
            .get_mut(part)
            .and_then(|p| p.lists.as_mut())
            .and_then(|l| l.action_items.get_mut(item))
            .filter(|a| a.quote == quote)
        else {
            return Ok(Some(OwnerChange::NoSuchItem));
        };
        if owner.is_some_and(|owner| !choices.contains(&owner)) {
            return Ok(Some(OwnerChange::NotAChoice));
        }
        action.owner = owner.map(str::to_string);
        let json = serde_json::to_string(&parts)
            .map_err(|e| macalla_core::Error::Meetings(format!("writing a summary: {e}")))?;
        self.update(
            "changing an owner",
            "UPDATE meetings SET summary_json = ?2 WHERE id = ?1",
            params![id, json],
        )?;
        Ok(Some(OwnerChange::Changed))
    }

    fn rename(&mut self, id: i64, title: &str) -> macalla_core::Result<bool> {
        self.update(
            "renaming a meeting",
            "UPDATE meetings SET title = ?2 WHERE id = ?1",
            params![id, title.trim()],
        )
    }

    fn set_folder(&mut self, id: i64, folder: Option<&str>) -> macalla_core::Result<bool> {
        self.update(
            "moving a meeting",
            "UPDATE meetings SET folder = ?2 WHERE id = ?1",
            params![id, folder_name(folder)],
        )
    }

    fn delete(&mut self, id: i64, now_ms: u64) -> macalla_core::Result<()> {
        self.update(
            "moving a meeting to the Trash",
            "UPDATE meetings SET deleted = ?2 WHERE id = ?1 AND deleted IS NULL",
            params![id, now_ms as i64],
        )
        .map(|_| ())
    }

    fn restore(&mut self, id: i64) -> macalla_core::Result<bool> {
        self.update(
            "restoring a meeting",
            "UPDATE meetings SET deleted = NULL WHERE id = ?1 AND deleted IS NOT NULL",
            params![id],
        )
    }

    fn delete_forever(&mut self, id: i64) -> macalla_core::Result<()> {
        let removed = self.update(
            "deleting a meeting",
            "DELETE FROM meetings WHERE id = ?1",
            params![id],
        )?;
        if removed {
            self.scrub()?;
        }
        Ok(())
    }

    fn empty_trash(&mut self) -> macalla_core::Result<usize> {
        self.erase_trashed("emptying the Trash", i64::MAX)
    }

    fn purge_trash(&mut self, cutoff_ms: u64) -> macalla_core::Result<usize> {
        self.erase_trashed("purging the Trash", cutoff_ms.min(i64::MAX as u64) as i64)
    }

    fn trash(&self, now_ms: u64) -> macalla_core::Result<Vec<Trashed>> {
        let error = |e| sqlite_error("listing the Trash", e);
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, started, title, origin, file_name, deleted, import_source
                 FROM meetings WHERE deleted IS NOT NULL
                 ORDER BY deleted DESC, id DESC",
            )
            .map_err(error)?;
        let rows = stmt
            .query_map([], |row| {
                let deleted_ms = row.get::<_, i64>(5)? as u64;
                Ok(Trashed {
                    id: row.get(0)?,
                    started_ms: row.get::<_, i64>(1)? as u64,
                    title: row.get(2)?,
                    origin: origin_from(&row.get::<_, String>(3)?, row.get(4)?, row.get(6)?),
                    deleted_ms,
                    days_left: trash_days_left(deleted_ms, now_ms),
                })
            })
            .map_err(error)?;
        rows.collect::<std::result::Result<_, _>>().map_err(error)
    }

    fn kept_ids(&self) -> macalla_core::Result<Vec<i64>> {
        let mut statement = self
            .conn
            .prepare("SELECT id FROM meetings WHERE ended IS NOT NULL AND deleted IS NULL ORDER BY started, id")
            .map_err(|e| sqlite_error("listing kept meetings", e))?;
        let ids = statement
            .query_map([], |row| row.get::<_, i64>(0))
            .map_err(|e| sqlite_error("listing kept meetings", e))?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|e| sqlite_error("listing kept meetings", e))?;
        Ok(ids)
    }

    fn library_id(&mut self) -> macalla_core::Result<String> {
        let kept: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'library_id'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| sqlite_error("reading the library's id", e))?;
        if let Some(id) = kept.filter(|id| !id.is_empty()) {
            return Ok(id);
        }
        let id = new_library_id();
        self.conn
            .execute(
                "INSERT INTO meta (key, value) VALUES ('library_id', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![id],
            )
            .map_err(|e| sqlite_error("keeping the library's id", e))?;
        Ok(id)
    }
}

/// 128 random bits as 32 hex digits, from the standard library alone: two
/// hashers with their own random keys (the operating system's randomness, per
/// process and per hasher) mixed with the time and the process id.
fn new_library_id() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let half = |salt: u64| {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u128(nanos);
        hasher.write_u32(std::process::id());
        hasher.write_u64(salt);
        hasher.finish()
    };
    format!("{:016x}{:016x}", half(1), half(2))
}

/// A summary part as this database keeps it. See the module doc.
#[derive(Serialize, Deserialize)]
struct StoredPart {
    start_ms: u64,
    end_ms: u64,
    lists: Option<StoredLists>,
}

#[derive(Serialize, Deserialize)]
struct StoredLists {
    key_points: Vec<StoredPoint>,
    decisions: Vec<StoredPoint>,
    action_items: Vec<StoredAction>,
    dropped: Vec<StoredDropped>,
    assumed_empty: usize,
    /// The notes the part was sent. A summary kept before notes were sent
    /// has neither field, and reads as one sent none.
    #[serde(default)]
    notes: String,
    #[serde(default)]
    notes_shortened: bool,
}

/// An item's source is `from_notes` and `turn` and `start_ms` of 0 when its
/// quote was found only in the notes. A summary kept before notes were sent
/// has no `from_notes`, and every item reads as said in the transcript.
#[derive(Serialize, Deserialize)]
struct StoredPoint {
    text: String,
    quote: String,
    turn: usize,
    start_ms: u64,
    #[serde(default)]
    from_notes: bool,
}

#[derive(Serialize, Deserialize)]
struct StoredAction {
    text: String,
    quote: String,
    owner: Option<String>,
    turn: usize,
    start_ms: u64,
    #[serde(default)]
    from_notes: bool,
}

/// The turn and time of an item's quote as stored, and whether it is from the
/// notes.
fn stored_source(said: &Option<Said>) -> (usize, u64, bool) {
    said.as_ref()
        .map_or((0, 0, true), |said| (said.turn, said.start_ms, false))
}

fn said_from(turn: usize, start_ms: u64, from_notes: bool) -> Option<Said> {
    (!from_notes).then_some(Said { turn, start_ms })
}

#[derive(Serialize, Deserialize)]
struct StoredDropped {
    section: Option<String>,
    line: String,
    cause: String,
}

impl StoredPart {
    fn from_part(part: &SummaryPart) -> Self {
        Self {
            start_ms: part.start_ms,
            end_ms: part.end_ms,
            lists: part.lists.as_ref().map(|l| StoredLists {
                key_points: l.key_points.iter().map(StoredPoint::from_point).collect(),
                decisions: l.decisions.iter().map(StoredPoint::from_point).collect(),
                action_items: l
                    .action_items
                    .iter()
                    .map(|a| {
                        let (turn, start_ms, from_notes) = stored_source(&a.said);
                        StoredAction {
                            text: a.text.clone(),
                            quote: a.quote.clone(),
                            owner: a.owner.clone(),
                            turn,
                            start_ms,
                            from_notes,
                        }
                    })
                    .collect(),
                dropped: l
                    .dropped
                    .iter()
                    .map(|d| StoredDropped {
                        section: d.section.map(|s| s.name().to_string()),
                        line: d.line.clone(),
                        cause: d.cause.name().to_string(),
                    })
                    .collect(),
                assumed_empty: l.assumed_empty,
                notes: l.notes.text.clone(),
                notes_shortened: l.notes.shortened,
            }),
        }
    }

    fn into_part(self) -> SummaryPart {
        SummaryPart {
            start_ms: self.start_ms,
            end_ms: self.end_ms,
            lists: self.lists.map(|l| PartLists {
                key_points: l
                    .key_points
                    .into_iter()
                    .map(StoredPoint::into_point)
                    .collect(),
                decisions: l
                    .decisions
                    .into_iter()
                    .map(StoredPoint::into_point)
                    .collect(),
                action_items: l
                    .action_items
                    .into_iter()
                    .map(|a| ActionItem {
                        text: a.text,
                        quote: a.quote,
                        owner: a.owner,
                        said: said_from(a.turn, a.start_ms, a.from_notes),
                    })
                    .collect(),
                // A line kept under a name this build does not know is left
                // out rather than failing the whole meeting.
                dropped: l
                    .dropped
                    .into_iter()
                    .filter_map(|d| {
                        Some(DroppedItem {
                            section: match d.section {
                                None => None,
                                Some(name) => Some(section_named(&name)?),
                            },
                            line: d.line,
                            cause: cause_named(&d.cause)?,
                        })
                    })
                    .collect(),
                assumed_empty: l.assumed_empty,
                notes: NotesSent {
                    text: l.notes,
                    shortened: l.notes_shortened,
                },
            }),
        }
    }
}

impl StoredPoint {
    fn from_point(p: &Point) -> Self {
        let (turn, start_ms, from_notes) = stored_source(&p.said);
        Self {
            text: p.text.clone(),
            quote: p.quote.clone(),
            turn,
            start_ms,
            from_notes,
        }
    }

    fn into_point(self) -> Point {
        Point {
            text: self.text,
            quote: self.quote,
            said: said_from(self.turn, self.start_ms, self.from_notes),
        }
    }
}

fn section_named(name: &str) -> Option<Section> {
    [Section::KeyPoints, Section::Decisions, Section::ActionItems]
        .into_iter()
        .find(|s| s.name() == name)
}

fn cause_named(name: &str) -> Option<DropCause> {
    [
        DropCause::Guard(DropReason::NoQuote),
        DropCause::Guard(DropReason::TooShort),
        DropCause::Guard(DropReason::NotFound),
        DropCause::OutsideSections,
    ]
    .into_iter()
    .find(|c| c.name() == name)
}

/// The plain rename and merge, without the reserved-name and merge rules of
/// [`MeetingStore::name_voice`]: set-up for tests of what a name changes.
#[cfg(test)]
impl SqliteMeetings {
    pub(crate) fn set_voice_name(
        &mut self,
        id: i64,
        voice: u8,
        name: Option<&str>,
    ) -> macalla_core::Result<bool> {
        let name = name.and_then(voice_name);
        self.change_voices(id, "naming a speaker", |tx| {
            if !Self::voices_in_use(tx, id)?.contains(&voice) {
                return Err(macalla_core::Error::Meetings(format!(
                    "naming a speaker: the meeting has no voice {voice}"
                )));
            }
            let result = match &name {
                Some(name) => tx.execute(
                    "INSERT INTO voice_names (meeting_id, voice, name) VALUES (?1, ?2, ?3)
                     ON CONFLICT(meeting_id, voice) DO UPDATE SET name = excluded.name",
                    params![id, voice, name],
                ),
                None => tx.execute(
                    "DELETE FROM voice_names WHERE meeting_id = ?1 AND voice = ?2",
                    params![id, voice],
                ),
            };
            result
                .map(|_| ())
                .map_err(|e| sqlite_error("naming a speaker", e))
        })
    }

    pub(crate) fn merge_voices(
        &mut self,
        id: i64,
        from: u8,
        into: u8,
    ) -> macalla_core::Result<bool> {
        self.change_voices(id, "merging speakers", |tx| {
            let in_use = Self::voices_in_use(tx, id)?;
            if from == into || !in_use.contains(&from) || !in_use.contains(&into) {
                return Err(macalla_core::Error::Meetings(format!(
                    "merging speakers: voice {from} cannot be merged into voice {into}"
                )));
            }
            tx.execute(
                "UPDATE turns SET voice = ?3 WHERE meeting_id = ?1 AND voice = ?2",
                params![id, from, into],
            )
            .map_err(|e| sqlite_error("merging speakers", e))?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(speaker: Option<&str>, start_ms: u64, text: &str) -> Turn {
        Turn {
            speaker: speaker.map(str::to_string),
            start_ms,
            end_ms: start_ms + 1_000,
            text: text.to_string(),
        }
    }

    fn live(started_ms: u64, title: &str) -> NewMeeting {
        NewMeeting {
            started_ms,
            title: title.to_string(),
            origin: Origin::Live,
            folder: None,
            cut_short: false,
            voices_lost: None,
        }
    }

    fn store() -> SqliteMeetings {
        SqliteMeetings::in_memory().unwrap()
    }

    #[test]
    fn a_meeting_kept_cut_short_stays_marked_and_others_are_not() {
        let mut s = store();
        let cut = s
            .create(NewMeeting {
                cut_short: true,
                ..live(1_000, "")
            })
            .unwrap();
        let whole = s.create(live(2_000, "")).unwrap();

        assert!(s.get(cut).unwrap().unwrap().cut_short);
        assert!(!s.get(whole).unwrap().unwrap().cut_short);
        let listed: Vec<(i64, bool)> = s
            .list()
            .unwrap()
            .iter()
            .map(|l| (l.id, l.cut_short))
            .collect();
        assert_eq!(listed, [(whole, false), (cut, true)]);
    }

    #[test]
    fn a_library_from_before_the_cut_short_mark_gains_it_unmarked() {
        let dir =
            std::env::temp_dir().join(format!("macalla-cut-short-migrate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("meetings.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            let old = SCHEMA.replace("cut_short     INTEGER NOT NULL DEFAULT 0,\n", "");
            assert_ne!(old, SCHEMA, "the old schema leaves the column out");
            conn.execute_batch(&old).unwrap();
            let has: bool = conn
                .query_row(
                    "SELECT COUNT(*) > 0 FROM pragma_table_info('meetings') WHERE name = 'cut_short'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(!has, "a version 4 table, with no cut_short");
            conn.execute(
                "INSERT INTO meetings (started, title, origin) VALUES (5, '', 'live')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO meta (key, value) VALUES ('db_version', '4')",
                [],
            )
            .unwrap();
        }
        let s = SqliteMeetings::open(&path).unwrap();
        let listed = s.list().unwrap();
        assert_eq!(listed.len(), 1);
        assert!(!listed[0].cut_short);
        assert_eq!(version_of(&path), DB_VERSION);
        assert_ne!(DB_VERSION, "4");
        // Closed first: Windows will not delete a folder whose database is open.
        drop(s);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_meeting_kept_with_its_voices_lost_says_why_until_that_is_cleared() {
        use macalla_core::meetings::VoicesLost;
        let mut s = store();
        let reasons = [
            VoicesLost::FellBehind,
            VoicesLost::SlowToFinish,
            VoicesLost::Failed,
        ];
        let ids: Vec<i64> = reasons
            .iter()
            .map(|why| {
                s.create(NewMeeting {
                    voices_lost: Some(*why),
                    ..live(1_000, "")
                })
                .unwrap()
            })
            .collect();
        let whole = s.create(live(2_000, "")).unwrap();

        for (id, why) in ids.iter().zip(reasons) {
            assert_eq!(s.get(*id).unwrap().unwrap().voices_lost, Some(why));
        }
        assert_eq!(s.get(whole).unwrap().unwrap().voices_lost, None);

        assert!(s.set_voices_lost(whole, Some(VoicesLost::Failed)).unwrap());
        assert_eq!(
            s.get(whole).unwrap().unwrap().voices_lost,
            Some(VoicesLost::Failed)
        );
        assert!(s.set_voices_lost(ids[0], None).unwrap());
        assert_eq!(s.get(ids[0]).unwrap().unwrap().voices_lost, None);
        assert!(!s.set_voices_lost(9_999, None).unwrap(), "no such meeting");
    }

    #[test]
    fn a_listed_meeting_says_why_its_voices_were_lost() {
        use macalla_core::meetings::VoicesLost;
        let mut s = store();
        let lost = s
            .create(NewMeeting {
                voices_lost: Some(VoicesLost::SlowToFinish),
                ..live(1_000, "")
            })
            .unwrap();
        let whole = s.create(live(2_000, "")).unwrap();
        let listed: Vec<(i64, Option<VoicesLost>)> = s
            .list()
            .unwrap()
            .iter()
            .map(|l| (l.id, l.voices_lost))
            .collect();
        assert_eq!(
            listed,
            [(whole, None), (lost, Some(VoicesLost::SlowToFinish))]
        );
    }

    #[test]
    fn turns_heard_again_and_why_their_voices_were_lost_land_together_or_not_at_all() {
        use macalla_core::meetings::VoicesLost;
        let mut s = store();
        let id = s.create(live(1_000, "")).unwrap();
        s.append_turns(id, &[turn(Some("Others"), 0, "live words")], &[Some(1)])
            .unwrap();

        assert!(s
            .replace_turns_noting(
                id,
                &[turn(Some("Others"), 0, "heard again")],
                &[],
                Some(VoicesLost::Failed),
            )
            .unwrap());
        let m = s.get(id).unwrap().unwrap();
        assert_eq!(m.turns[0].text, "heard again");
        assert_eq!(m.voices, [None]);
        assert_eq!(m.voices_lost, Some(VoicesLost::Failed));
        assert!(
            !s.replace_turns_noting(9_999, &[], &[], None).unwrap(),
            "no such meeting"
        );

        // The notice cannot be written: neither are the turns.
        s.conn
            .execute_batch(
                "CREATE TRIGGER refuse_the_notice BEFORE UPDATE OF voices_lost ON meetings
                 BEGIN SELECT RAISE(ABORT, 'refused'); END;",
            )
            .unwrap();
        assert!(s
            .replace_turns_noting(
                id,
                &[turn(Some("Others"), 0, "a third time")],
                &[Some(2)],
                None
            )
            .is_err());
        let m = s.get(id).unwrap().unwrap();
        assert_eq!(m.turns[0].text, "heard again", "the turns stand");
        assert_eq!(m.voices_lost, Some(VoicesLost::Failed));
    }

    #[test]
    fn a_library_from_before_the_voices_mark_reads_without_it() {
        let dir = std::env::temp_dir().join(format!(
            "macalla-voices-lost-migrate-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("meetings.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            let old = SCHEMA.replace("voices_lost   TEXT,\n", "");
            assert_ne!(old, SCHEMA, "the old schema leaves the column out");
            conn.execute_batch(&old).unwrap();
            let has: bool = conn
                .query_row(
                    "SELECT COUNT(*) > 0 FROM pragma_table_info('meetings') WHERE name = 'voices_lost'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(!has, "a version 5 table, with no voices_lost");
            conn.execute(
                "INSERT INTO meetings (started, title, origin) VALUES (5, '', 'live')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO meta (key, value) VALUES ('db_version', '5')",
                [],
            )
            .unwrap();
        }
        let mut s = SqliteMeetings::open(&path).unwrap();
        let id = s.list().unwrap()[0].id;
        assert_eq!(s.get(id).unwrap().unwrap().voices_lost, None);
        assert_eq!(version_of(&path), DB_VERSION);
        assert_ne!(DB_VERSION, "5");
        // And it takes the mark once it has the column.
        assert!(s
            .set_voices_lost(id, Some(macalla_core::meetings::VoicesLost::Failed))
            .unwrap());
        // Closed first: Windows will not delete a folder whose database is open.
        drop(s);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn new_import(name: &str) -> NewImport {
        NewImport {
            name: name.into(),
            from: ImportSource::Otter,
            started_ms: 1_000,
            title: " Weekly sync ".into(),
        }
    }

    fn import(name: &str) -> NewMeeting {
        NewMeeting {
            origin: Origin::Import {
                name: name.into(),
                from: ImportSource::Otter,
            },
            ..live(1_000, "Weekly sync")
        }
    }

    #[test]
    fn an_imported_meeting_reads_back_with_the_tool_it_came_from() {
        let mut s = store();
        let origin = import("Weekly sync.txt").origin;
        let id = s.create(import("Weekly sync.txt")).unwrap();
        assert_eq!(s.get(id).unwrap().unwrap().origin, origin);
        assert_eq!(s.list().unwrap()[0].origin, origin);
        // Kept as a file, so a build from before imports shows it as one,
        // never as a live meeting.
        let stored: (String, Option<String>) = s
            .conn
            .query_row(
                "SELECT origin, import_source FROM meetings WHERE id = ?1",
                params![id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(stored, ("file".to_string(), Some("otter".to_string())));
        s.delete(id, 5).unwrap();
        assert_eq!(s.trash(5).unwrap()[0].origin, origin);
    }

    #[test]
    fn an_import_from_a_tool_this_build_does_not_know_reads_as_a_file() {
        let s = store();
        s.conn
            .execute(
                "INSERT INTO meetings (started, title, origin, file_name, import_source)
                 VALUES (5, 'x', 'file', 'call.json', 'some-later-tool')",
                [],
            )
            .unwrap();
        let origins: Vec<Origin> = s.list().unwrap().into_iter().map(|l| l.origin).collect();
        assert_eq!(
            origins,
            [Origin::File {
                name: "call.json".into()
            }]
        );
    }

    #[test]
    fn an_import_is_kept_whole_with_its_turns_end_and_hash_in_one_write() {
        let mut s = store();
        let turns = [
            turn(Some("Aoife"), 0, "hi"),
            turn(Some("Brian"), 7_000, "yes"),
        ];
        let kept = s
            .keep_import(new_import("a.txt"), &turns, 9_000, "abc")
            .unwrap();
        let crate::import::Imported::Kept(id) = kept else {
            panic!("{kept:?}");
        };
        let m = s.get(id).unwrap().unwrap();
        assert_eq!(m.turns, turns);
        assert_eq!(m.voices, [None, None]);
        assert_eq!(m.ended_ms, Some(9_000));
        assert_eq!(m.title, "Weekly sync");
        assert_eq!(
            m.origin,
            Origin::Import {
                name: "a.txt".into(),
                from: ImportSource::Otter
            }
        );
        assert_eq!(s.imported("abc").unwrap(), Some(id));
        assert_eq!(
            s.keep_import(new_import("b.txt"), &turns, 9_000, "abc")
                .unwrap(),
            crate::import::Imported::AlreadyThere(id),
        );
        assert_eq!(s.list().unwrap().len(), 1);

        // A turn that cannot be written: nothing of the meeting is kept.
        s.conn
            .execute_batch(
                "CREATE TRIGGER refuse_turns BEFORE INSERT ON turns
                 BEGIN SELECT RAISE(ABORT, 'refused'); END;",
            )
            .unwrap();
        assert!(s
            .keep_import(new_import("c.txt"), &turns, 9_000, "abd")
            .is_err());
        assert_eq!(s.list().unwrap().len(), 1);
        assert_eq!(s.imported("abd").unwrap(), None);
    }

    #[test]
    fn an_import_is_found_by_its_hash_only_while_it_is_in_the_library() {
        let mut s = store();
        assert_eq!(s.imported("abc").unwrap(), None);
        let keep = |s: &mut SqliteMeetings| match s
            .keep_import(new_import("a.txt"), &[], 1_000, "abc")
            .unwrap()
        {
            crate::import::Imported::Kept(id) => id,
            other => panic!("{other:?}"),
        };
        let id = keep(&mut s);
        assert_eq!(s.imported("abc").unwrap(), Some(id));
        assert_eq!(s.imported("abd").unwrap(), None);
        s.delete(id, 5).unwrap();
        assert_eq!(s.imported("abc").unwrap(), None, "in the Trash");
        // Brought in again while the first is in the Trash, then the first
        // restored: two meetings share the hash, and the older is found.
        let again = keep(&mut s);
        assert!(s.restore(id).unwrap());
        assert_eq!(s.list().unwrap().len(), 2);
        assert_eq!(s.imported("abc").unwrap(), Some(id));
        s.delete_forever(id).unwrap();
        assert_eq!(s.imported("abc").unwrap(), Some(again));
        s.delete_forever(again).unwrap();
        assert_eq!(s.imported("abc").unwrap(), None, "erased");
    }

    #[test]
    fn a_version_6_library_opens_at_version_7_and_takes_imports() {
        let path = temp_db("v6");
        {
            let conn = Connection::open(&path).unwrap();
            let v6 = SCHEMA
                .replace("import_source TEXT,\n", "")
                .replace("import_hash   TEXT,\n", "");
            conn.execute_batch(&v6).unwrap();
            conn.execute(
                "INSERT INTO meetings (id, started, title, origin, file_name, voices_lost)
                 VALUES (7, 100, 'Old', 'file', 'call.m4a', 'failed')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO meta (key, value) VALUES ('db_version', '6')",
                [],
            )
            .unwrap();
            for column in ["import_source", "import_hash"] {
                let has: bool = conn
                    .query_row(
                        "SELECT COUNT(*) > 0 FROM pragma_table_info('meetings') WHERE name = ?1",
                        params![column],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert!(!has, "a version 6 table, with no {column}");
            }
        }
        let mut s = SqliteMeetings::open(&path).unwrap();
        let old = s.get(7).unwrap().unwrap();
        assert_eq!(
            old.origin,
            Origin::File {
                name: "call.m4a".into()
            }
        );
        assert_eq!(old.voices_lost, Some(VoicesLost::Failed));
        assert_eq!(s.imported("abc").unwrap(), None);
        let kept = s.keep_import(new_import("a.txt"), &[], 200, "abc").unwrap();
        assert_eq!(
            s.imported("abc")
                .unwrap()
                .map(crate::import::Imported::Kept),
            Some(kept)
        );
        assert_eq!(version_of(&path), DB_VERSION);
        assert_eq!(DB_VERSION, "7");
        drop(s);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_new_meeting_reads_back_with_nothing_in_it_yet() {
        let mut s = store();
        let id = s
            .create(NewMeeting {
                started_ms: 1_000,
                title: "  Weekly sync ".into(),
                origin: Origin::File {
                    name: "call.m4a".into(),
                },
                folder: Some(" Team ".into()),
                cut_short: false,
                voices_lost: None,
            })
            .unwrap();
        let m = s.get(id).unwrap().unwrap();
        assert_eq!(m.started_ms, 1_000);
        assert_eq!(m.ended_ms, None);
        assert_eq!(m.title, "Weekly sync");
        assert_eq!(
            m.origin,
            Origin::File {
                name: "call.m4a".into()
            }
        );
        assert_eq!(m.folder.as_deref(), Some("Team"));
        assert!(m.turns.is_empty());
        assert_eq!(m.notes, "");
        assert_eq!(m.summary, None);
    }

    #[test]
    fn a_meeting_that_is_not_there_reads_as_none_and_changes_nothing() {
        let mut s = store();
        assert_eq!(s.get(42).unwrap(), None);
        assert!(!s.append_turns(42, &[turn(None, 0, "hi")], &[]).unwrap());
        assert!(!s.replace_turns(42, &[], &[]).unwrap());
        assert!(!s.finish(42, 5).unwrap());
        assert!(!s.set_notes(42, "x").unwrap());
        assert!(!s.set_summary(42, &[]).unwrap());
        assert!(!s.rename(42, "x").unwrap());
        assert!(!s.set_folder(42, Some("x")).unwrap());
        s.delete(42, 0).unwrap();
        assert!(s.list().unwrap().is_empty());
    }

    #[test]
    fn turns_appended_in_batches_read_back_in_meeting_order() {
        let mut s = store();
        let id = s.create(live(0, "")).unwrap();
        assert!(s
            .append_turns(
                id,
                &[turn(Some("You"), 0, "one"), turn(Some("Others"), 1, "two")],
                &[]
            )
            .unwrap());
        assert!(s
            .append_turns(id, &[turn(Some("You"), 2, "three")], &[])
            .unwrap());
        let texts: Vec<String> = s
            .get(id)
            .unwrap()
            .unwrap()
            .turns
            .into_iter()
            .map(|t| t.text)
            .collect();
        assert_eq!(texts, ["one", "two", "three"]);
    }

    #[test]
    fn replacing_turns_drops_the_old_ones_and_later_appends_follow_the_new() {
        let mut s = store();
        let id = s.create(live(0, "")).unwrap();
        s.append_turns(id, &[turn(None, 0, "um one"), turn(None, 1, "uh two")], &[])
            .unwrap();
        s.replace_turns(id, &[turn(None, 0, "One.")], &[]).unwrap();
        s.append_turns(id, &[turn(None, 2, "Three.")], &[]).unwrap();
        let m = s.get(id).unwrap().unwrap();
        assert_eq!(
            m.turns,
            vec![turn(None, 0, "One."), turn(None, 2, "Three.")]
        );
    }

    #[test]
    fn notes_end_title_and_folder_are_kept() {
        let mut s = store();
        let id = s.create(live(0, "Draft")).unwrap();
        assert!(s.set_notes(id, "Ask about the budget\n").unwrap());
        assert!(s.finish(id, 60_000).unwrap());
        assert!(s.rename(id, "  Budget call  ").unwrap());
        assert!(s.set_folder(id, Some("Clients")).unwrap());
        let m = s.get(id).unwrap().unwrap();
        assert_eq!(m.notes, "Ask about the budget\n");
        assert_eq!(m.ended_ms, Some(60_000));
        assert_eq!(m.title, "Budget call");
        assert_eq!(m.folder.as_deref(), Some("Clients"));
        assert!(s.set_folder(id, Some("   ")).unwrap());
        assert_eq!(s.get(id).unwrap().unwrap().folder, None);
    }

    fn summary() -> Vec<SummaryPart> {
        vec![
            SummaryPart {
                start_ms: 0,
                end_ms: 10_000,
                lists: Some(PartLists {
                    key_points: vec![Point {
                        text: "The launch moves".into(),
                        quote: "we move the launch".into(),
                        said: Some(Said {
                            turn: 1,
                            start_ms: 4_000,
                        }),
                    }],
                    decisions: vec![],
                    action_items: vec![ActionItem {
                        text: "Send the draft".into(),
                        quote: "I will send the draft".into(),
                        owner: Some("You".into()),
                        said: Some(Said {
                            turn: 2,
                            start_ms: 8_000,
                        }),
                    }],
                    dropped: vec![
                        DroppedItem {
                            section: Some(Section::Decisions),
                            line: "- Ship it".into(),
                            cause: DropCause::Guard(DropReason::NoQuote),
                        },
                        DroppedItem {
                            section: None,
                            line: "Sure, here is".into(),
                            cause: DropCause::OutsideSections,
                        },
                    ],
                    assumed_empty: 1,
                    notes: NotesSent::default(),
                }),
            },
            SummaryPart {
                start_ms: 10_000,
                end_ms: 20_000,
                lists: None,
            },
        ]
    }

    #[test]
    fn a_summary_reads_back_as_it_was_kept_including_a_failed_part() {
        let mut s = store();
        let id = s.create(live(0, "")).unwrap();
        assert!(s.set_summary(id, &summary()).unwrap());
        assert_eq!(s.get(id).unwrap().unwrap().summary, Some(summary()));
        assert!(s.set_summary(id, &summary()[1..]).unwrap());
        assert_eq!(
            s.get(id).unwrap().unwrap().summary,
            Some(summary()[1..].to_vec())
        );
    }

    /// The owner of action item `item` of part `part`, as kept.
    fn owner_of(s: &SqliteMeetings, id: i64, part: usize, item: usize) -> Option<String> {
        s.get(id).unwrap().unwrap().summary.unwrap()[part]
            .lists
            .as_ref()
            .unwrap()
            .action_items[item]
            .owner
            .clone()
    }

    const QUOTE: &str = "I will send the draft";

    const CHOICES: &[&str] = &["Aoife", macalla_core::meetings::YOU_SPEAKER];

    #[test]
    fn an_action_items_owner_is_changed_and_kept_and_nothing_else_is() {
        let mut s = store();
        let id = s.create(live(0, "")).unwrap();
        s.set_summary(id, &summary()).unwrap();
        assert_eq!(
            s.set_action_owner(id, 0, 0, QUOTE, Some("Aoife"), CHOICES)
                .unwrap(),
            Some(OwnerChange::Changed)
        );
        let mut expected = summary();
        expected[0].lists.as_mut().unwrap().action_items[0].owner = Some("Aoife".into());
        assert_eq!(s.get(id).unwrap().unwrap().summary, Some(expected));
        assert_eq!(
            s.set_action_owner(id, 0, 0, QUOTE, None, CHOICES).unwrap(),
            Some(OwnerChange::Changed)
        );
        assert_eq!(owner_of(&s, id, 0, 0), None);
    }

    #[test]
    fn an_owner_for_an_item_that_is_not_there_or_not_a_choice_is_refused_and_changes_nothing() {
        let mut s = store();
        let id = s.create(live(0, "")).unwrap();
        let empty = s.create(live(1, "")).unwrap();
        s.set_summary(id, &summary()).unwrap();
        let refused = |s: &mut SqliteMeetings, id, part, item, owner| {
            s.set_action_owner(id, part, item, QUOTE, owner, CHOICES)
                .unwrap()
        };
        // No such item, a part past the end, a failed part, and no summary.
        assert_eq!(
            refused(&mut s, id, 0, 1, Some("Aoife")),
            Some(OwnerChange::NoSuchItem)
        );
        assert_eq!(
            refused(&mut s, id, 2, 0, Some("Aoife")),
            Some(OwnerChange::NoSuchItem)
        );
        assert_eq!(
            refused(&mut s, id, 1, 0, Some("Aoife")),
            Some(OwnerChange::NoSuchItem)
        );
        assert_eq!(
            refused(&mut s, empty, 0, 0, None),
            Some(OwnerChange::NoSuchItem)
        );
        // Others is not offered, nor is a name in another case.
        assert_eq!(
            refused(&mut s, id, 0, 0, Some("Others")),
            Some(OwnerChange::NotAChoice)
        );
        assert_eq!(
            refused(&mut s, id, 0, 0, Some("aoife")),
            Some(OwnerChange::NotAChoice)
        );
        assert_eq!(refused(&mut s, 999, 0, 0, None), None);
        assert_eq!(s.get(id).unwrap().unwrap().summary, Some(summary()));
        assert_eq!(s.get(empty).unwrap().unwrap().summary, None);
    }

    #[test]
    fn an_owner_for_an_item_the_summary_no_longer_has_there_is_refused_and_changes_nothing() {
        let mut s = store();
        let id = s.create(live(0, "")).unwrap();
        s.set_summary(id, &summary()).unwrap();
        // The page showed an item at (0, 0); the summary was written again
        // and a different item now sits there.
        let mut rewritten = summary();
        rewritten[0].lists.as_mut().unwrap().action_items[0].quote = "I will book the room".into();
        s.set_summary(id, &rewritten).unwrap();
        assert_eq!(
            s.set_action_owner(id, 0, 0, QUOTE, Some("Aoife"), CHOICES)
                .unwrap(),
            Some(OwnerChange::NoSuchItem)
        );
        assert_eq!(s.get(id).unwrap().unwrap().summary, Some(rewritten));
    }

    #[test]
    fn a_summary_kept_again_replaces_a_changed_owner() {
        let mut s = store();
        let id = s.create(live(0, "")).unwrap();
        s.set_summary(id, &summary()).unwrap();
        s.set_action_owner(id, 0, 0, QUOTE, Some("Aoife"), CHOICES)
            .unwrap();
        assert_eq!(owner_of(&s, id, 0, 0).as_deref(), Some("Aoife"));
        s.set_summary(id, &summary()).unwrap();
        assert_eq!(owner_of(&s, id, 0, 0).as_deref(), Some("You"));
    }

    #[test]
    fn items_from_the_notes_and_the_notes_sent_read_back_as_they_were_kept() {
        let mut s = store();
        let id = s.create(live(0, "")).unwrap();
        let mut kept = summary();
        let lists = kept[0].lists.as_mut().unwrap();
        lists.key_points[0].said = None;
        lists.action_items[0].said = None;
        lists.notes = NotesSent {
            text: "Ask about the budget".into(),
            shortened: true,
        };
        assert!(s.set_summary(id, &kept).unwrap());
        assert_eq!(s.get(id).unwrap().unwrap().summary, Some(kept));
    }

    #[test]
    fn a_summary_kept_before_notes_existed_loads_as_said_in_the_transcript() {
        let mut s = store();
        let id = s.create(live(0, "")).unwrap();
        let old = r#"[{"start_ms":0,"end_ms":10000,"lists":{
            "key_points":[{"text":"The launch moves","quote":"we move the launch","turn":1,"start_ms":4000}],
            "decisions":[],
            "action_items":[{"text":"Send the draft","quote":"I will send the draft","owner":"You","turn":2,"start_ms":8000}],
            "dropped":[],"assumed_empty":0}}]"#;
        s.conn
            .execute(
                "UPDATE meetings SET summary_json = ?2 WHERE id = ?1",
                params![id, old],
            )
            .unwrap();

        let parts = s.get(id).unwrap().unwrap().summary.expect("a summary");
        let lists = parts[0].lists.as_ref().unwrap();
        assert_eq!(
            lists.key_points[0].said,
            Some(Said {
                turn: 1,
                start_ms: 4_000
            })
        );
        assert_eq!(
            lists.action_items[0].said,
            Some(Said {
                turn: 2,
                start_ms: 8_000
            })
        );
        assert_eq!(lists.notes, NotesSent::default());
    }

    #[test]
    fn the_library_lists_newest_first_with_people_and_without_words() {
        let mut s = store();
        let old = s.create(live(1_000, "Old")).unwrap();
        let new = s.create(live(2_000, "New")).unwrap();
        s.append_turns(
            new,
            &[
                turn(Some("Others"), 0, "a"),
                turn(None, 1, "b"),
                turn(Some("You"), 2, "c"),
                turn(Some("Others"), 3, "d"),
            ],
            &[],
        )
        .unwrap();
        s.set_summary(old, &summary()).unwrap();
        let list = s.list().unwrap();
        assert_eq!(list.iter().map(|l| l.id).collect::<Vec<_>>(), [new, old]);
        assert_eq!(list[0].people, [speaker("Others"), speaker("You")]);
        assert!(!list[0].has_summary);
        assert!(list[1].people.is_empty());
        assert!(list[1].has_summary);
    }

    #[test]
    fn a_deleted_meeting_takes_its_turns_and_its_id_is_never_reused() {
        let mut s = store();
        let first = s.create(live(0, "")).unwrap();
        s.append_turns(first, &[turn(None, 0, "secret")], &[])
            .unwrap();
        s.delete_forever(first).unwrap();
        assert_eq!(s.get(first).unwrap(), None);
        let orphans: i64 = s
            .conn
            .query_row("SELECT COUNT(*) FROM turns", [], |r| r.get(0))
            .unwrap();
        assert_eq!(orphans, 0);
        let second = s.create(live(0, "")).unwrap();
        assert_ne!(second, first);
        assert!(!s.set_summary(first, &summary()).unwrap());
    }

    fn three_turns() -> Vec<Turn> {
        vec![
            turn(Some("Others"), 0, "a"),
            turn(Some("Others"), 1, "b"),
            turn(Some("You"), 2, "c"),
        ]
    }

    #[test]
    fn voices_kept_beside_turns_read_back_equal() {
        let mut s = store();
        let id = s.create(live(0, "")).unwrap();
        let voices = [Some(1), Some(2), None];
        s.append_turns(id, &three_turns(), &voices).unwrap();
        let m = s.get(id).unwrap().unwrap();
        assert_eq!(m.voices, voices);
        assert_eq!(m.turns, three_turns());
    }

    #[test]
    fn voices_appended_in_batches_stay_beside_their_turns() {
        let mut s = store();
        let id = s.create(live(0, "")).unwrap();
        s.append_turns(id, &three_turns()[..2], &[Some(3), Some(4)])
            .unwrap();
        s.append_turns(id, &three_turns()[2..], &[]).unwrap();
        assert_eq!(s.get(id).unwrap().unwrap().voices, [Some(3), Some(4), None]);
    }

    #[test]
    fn voices_of_the_wrong_length_are_not_kept() {
        for voices in [vec![Some(1)], vec![Some(1), Some(2), Some(3), Some(4)]] {
            let mut s = store();
            let id = s.create(live(0, "")).unwrap();
            s.append_turns(id, &three_turns(), &voices).unwrap();
            let m = s.get(id).unwrap().unwrap();
            assert_eq!(m.turns, three_turns(), "the words are kept");
            assert_eq!(m.voices, [None, None, None], "{voices:?}");
        }
    }

    #[test]
    fn turns_with_no_voices_read_back_with_none_for_each() {
        let mut s = store();
        let id = s.create(live(0, "")).unwrap();
        s.append_turns(id, &three_turns(), &[]).unwrap();
        assert_eq!(s.get(id).unwrap().unwrap().voices, [None, None, None]);
        let empty = s.create(live(1, "")).unwrap();
        assert!(s.get(empty).unwrap().unwrap().voices.is_empty());
    }

    #[test]
    fn replacing_turns_replaces_their_voices_too() {
        let mut s = store();
        let id = s.create(live(0, "")).unwrap();
        s.append_turns(id, &three_turns(), &[Some(1), Some(2), Some(1)])
            .unwrap();
        s.replace_turns(id, &three_turns()[..2], &[Some(2), Some(1)])
            .unwrap();
        assert_eq!(s.get(id).unwrap().unwrap().voices, [Some(2), Some(1)]);
        s.replace_turns(id, &three_turns(), &[]).unwrap();
        assert_eq!(s.get(id).unwrap().unwrap().voices, [None, None, None]);
    }

    /// What the library was before `voice`: the schema at `db_version` 1.
    const SCHEMA_V1: &str = "
        CREATE TABLE meetings (
            id INTEGER PRIMARY KEY AUTOINCREMENT, started INTEGER NOT NULL,
            ended INTEGER, title TEXT NOT NULL, origin TEXT NOT NULL,
            file_name TEXT, folder TEXT, notes TEXT NOT NULL DEFAULT '',
            summary_json TEXT
        );
        CREATE TABLE turns (
            meeting_id INTEGER NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
            idx INTEGER NOT NULL, speaker TEXT, start_ms INTEGER NOT NULL,
            end_ms INTEGER NOT NULL, text TEXT NOT NULL,
            PRIMARY KEY (meeting_id, idx)
        );
        CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT);
        INSERT INTO meta (key, value) VALUES ('db_version', '1');
        INSERT INTO meetings (id, started, title, origin) VALUES (7, 100, 'Old', 'live');
        INSERT INTO turns VALUES (7, 0, 'You', 0, 1000, 'hello');
        INSERT INTO turns VALUES (7, 1, 'Others', 1000, 2000, 'hi');
    ";

    fn temp_db(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "macalla-meetings-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("meetings.sqlite")
    }

    #[test]
    fn a_library_from_before_voices_opens_with_no_voice_and_the_new_version() {
        let path = temp_db("migrate");
        Connection::open(&path)
            .unwrap()
            .execute_batch(SCHEMA_V1)
            .unwrap();
        {
            let mut s = SqliteMeetings::open(&path).unwrap();
            let m = s.get(7).unwrap().unwrap();
            assert_eq!(m.turns.len(), 2);
            assert_eq!(m.turns[1].text, "hi");
            assert_eq!(m.voices, [None, None]);
            // The migrated table takes voices for new turns.
            let id = s.create(live(5, "New")).unwrap();
            s.append_turns(id, &three_turns(), &[Some(1), None, Some(2)])
                .unwrap();
            assert_eq!(s.get(id).unwrap().unwrap().voices, [Some(1), None, Some(2)]);
        }
        let version: String = Connection::open(&path)
            .unwrap()
            .query_row("SELECT value FROM meta WHERE key = 'db_version'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(version, DB_VERSION);
        assert_ne!(version, "1");
        // Opening it again is a no-op.
        SqliteMeetings::open(&path).unwrap();
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    fn version_of(path: &std::path::Path) -> String {
        Connection::open(path)
            .unwrap()
            .query_row("SELECT value FROM meta WHERE key = 'db_version'", [], |r| {
                r.get(0)
            })
            .unwrap()
    }

    #[test]
    fn two_connections_opening_a_version_1_library_at_once_both_succeed() {
        let path = temp_db("race");
        let setup = Connection::open(&path).unwrap();
        // A library a build has opened before is already in WAL mode. The
        // first switch into WAL can answer "locked" to a rival at once,
        // which is not what this test is about.
        setup.pragma_update(None, "journal_mode", "WAL").unwrap();
        setup.execute_batch(SCHEMA_V1).unwrap();
        drop(setup);
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let path = path.clone();
                std::thread::spawn(move || SqliteMeetings::open(&path).map(|_| ()))
            })
            .collect();
        for h in handles {
            h.join().unwrap().unwrap();
        }
        assert_eq!(version_of(&path), DB_VERSION);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn an_old_build_inserting_turns_without_voice_reads_back_none() {
        let path = temp_db("oldbuild");
        drop(SqliteMeetings::open(&path).unwrap());
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "INSERT INTO meetings (id, started, title, origin) VALUES (1, 0, 'x', 'live');
             INSERT INTO turns (meeting_id, idx, speaker, start_ms, end_ms, text)
             VALUES (1, 0, NULL, 0, 1, 'old build');",
        )
        .unwrap();
        drop(conn);
        let s = SqliteMeetings::open(&path).unwrap();
        assert_eq!(s.get(1).unwrap().unwrap().voices, [None]);
        drop(s);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_stored_number_that_is_not_a_voice_reads_as_none_with_the_turns_intact() {
        for bad in ["300", "-1"] {
            let path = temp_db("badvoice");
            let id = {
                let mut s = SqliteMeetings::open(&path).unwrap();
                let id = s.create(live(0, "")).unwrap();
                s.append_turns(id, &three_turns(), &[Some(1), Some(2), Some(3)])
                    .unwrap();
                id
            };
            Connection::open(&path)
                .unwrap()
                .execute(&format!("UPDATE turns SET voice = {bad} WHERE idx = 1"), [])
                .unwrap();
            let m = SqliteMeetings::open(&path)
                .unwrap()
                .get(id)
                .unwrap()
                .unwrap();
            assert_eq!(m.voices, [Some(1), None, Some(3)], "{bad}");
            assert_eq!(m.turns, three_turns());
            std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
        }
    }

    #[test]
    fn a_library_stamped_version_1_that_already_has_the_column_opens_at_the_current_version() {
        let path = temp_db("stamped");
        drop(SqliteMeetings::open(&path).unwrap());
        Connection::open(&path)
            .unwrap()
            .execute("UPDATE meta SET value = '1' WHERE key = 'db_version'", [])
            .unwrap();
        drop(SqliteMeetings::open(&path).unwrap());
        assert_eq!(version_of(&path), DB_VERSION);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_newer_stamp_is_not_lowered_by_opening() {
        let path = temp_db("newer");
        drop(SqliteMeetings::open(&path).unwrap());
        Connection::open(&path)
            .unwrap()
            .execute("UPDATE meta SET value = '9' WHERE key = 'db_version'", [])
            .unwrap();
        drop(SqliteMeetings::open(&path).unwrap());
        assert_eq!(version_of(&path), "9");
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_library_on_disk_survives_being_closed_and_opened() {
        let dir = std::env::temp_dir().join(format!(
            "macalla-meetings-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("nested").join("meetings.sqlite");
        let id = {
            let mut s = SqliteMeetings::open(&path).unwrap();
            let id = s.create(live(5, "Kept")).unwrap();
            s.append_turns(id, &[turn(Some("You"), 0, "hello")], &[])
                .unwrap();
            id
        };
        let s = SqliteMeetings::open(&path).unwrap();
        let m = s.get(id).unwrap().unwrap();
        assert_eq!(m.title, "Kept");
        assert_eq!(m.turns.len(), 1);
        drop(s);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// What the library was at `db_version` 2: voices, no names.
    const SCHEMA_V2: &str = "
        CREATE TABLE meetings (
            id INTEGER PRIMARY KEY AUTOINCREMENT, started INTEGER NOT NULL,
            ended INTEGER, title TEXT NOT NULL, origin TEXT NOT NULL,
            file_name TEXT, folder TEXT, notes TEXT NOT NULL DEFAULT '',
            summary_json TEXT
        );
        CREATE TABLE turns (
            meeting_id INTEGER NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
            idx INTEGER NOT NULL, speaker TEXT, start_ms INTEGER NOT NULL,
            end_ms INTEGER NOT NULL, text TEXT NOT NULL, voice INTEGER,
            PRIMARY KEY (meeting_id, idx)
        );
        CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT);
        INSERT INTO meta (key, value) VALUES ('db_version', '2');
        INSERT INTO meetings (id, started, title, origin) VALUES (7, 100, 'Old', 'live');
        INSERT INTO turns VALUES (7, 0, 'Others', 0, 1000, 'hello', 1);
        INSERT INTO turns VALUES (7, 1, 'Others', 1000, 2000, 'hi', 2);
    ";

    /// A meeting of four turns: You, then Others as voices 1, 2 and none.
    fn four_turns() -> Vec<Turn> {
        vec![
            turn(Some("You"), 0, "hello"),
            turn(Some("Others"), 1_000, "hi"),
            turn(Some("Others"), 2_000, "so"),
            turn(Some("Others"), 3_000, "right"),
        ]
    }

    fn spoken_meeting(s: &mut SqliteMeetings) -> i64 {
        let id = s.create(live(0, "")).unwrap();
        s.append_turns(id, &four_turns(), &[None, Some(1), Some(2), None])
            .unwrap();
        s.finish(id, 1).unwrap();
        id
    }

    #[test]
    fn a_library_at_version_2_opens_with_no_names_and_takes_them() {
        let path = temp_db("v2");
        Connection::open(&path)
            .unwrap()
            .execute_batch(SCHEMA_V2)
            .unwrap();
        {
            let mut s = SqliteMeetings::open(&path).unwrap();
            let m = s.get(7).unwrap().unwrap();
            assert_eq!(m.voices, [Some(1), Some(2)]);
            assert!(m.voice_names.is_empty());
            s.finish(7, 1).unwrap();
            assert!(s.set_voice_name(7, 2, Some("Priya")).unwrap());
        }
        assert_eq!(version_of(&path), DB_VERSION);
        assert_ne!(DB_VERSION, "2");
        let s = SqliteMeetings::open(&path).unwrap();
        assert_eq!(s.get(7).unwrap().unwrap().voice_names[&2], "Priya");
        // Windows will not remove a file that is still open.
        drop(s);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_name_is_kept_trimmed_per_meeting_and_blank_clears_it() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        let a = spoken_meeting(&mut s);
        let b = spoken_meeting(&mut s);
        assert!(s.set_voice_name(a, 2, Some("  Priya  Nair ")).unwrap());
        assert_eq!(s.get(a).unwrap().unwrap().voice_names[&2], "Priya Nair");
        assert!(s.get(b).unwrap().unwrap().voice_names.is_empty());
        assert!(s.set_voice_name(a, 2, Some("Priya")).unwrap());
        assert_eq!(s.get(a).unwrap().unwrap().voice_names[&2], "Priya");
        for blank in [None, Some("   ")] {
            assert!(s.set_voice_name(a, 2, blank).unwrap());
            assert!(s.get(a).unwrap().unwrap().voice_names.is_empty());
            s.set_voice_name(a, 2, Some("Priya")).unwrap();
        }
    }

    #[test]
    fn naming_a_speaker_the_meeting_does_not_have_or_a_missing_meeting_is_refused() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        let id = spoken_meeting(&mut s);
        assert!(s.set_voice_name(id, 5, Some("Priya")).is_err());
        assert!(s.get(id).unwrap().unwrap().voice_names.is_empty());
        assert!(!s.set_voice_name(999, 1, Some("Priya")).unwrap());
    }

    #[test]
    fn names_go_with_their_meeting_and_with_voices_a_replacement_no_longer_has() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        let id = spoken_meeting(&mut s);
        s.set_voice_name(id, 1, Some("Aoife")).unwrap();
        s.set_voice_name(id, 2, Some("Priya")).unwrap();
        // A tidied transcript keeps its voices, and so their names.
        s.replace_turns(id, &four_turns(), &[None, Some(1), Some(2), None])
            .unwrap();
        assert_eq!(s.get(id).unwrap().unwrap().voice_names.len(), 2);
        // One that drops voice 2 drops its name, never leaving it for a
        // later voice 2 to inherit.
        s.replace_turns(id, &four_turns(), &[None, Some(1), None, None])
            .unwrap();
        let names = s.get(id).unwrap().unwrap().voice_names;
        assert_eq!(names.len(), 1);
        assert_eq!(names[&1], "Aoife");
        s.delete_forever(id).unwrap();
        let count: i64 = s
            .conn
            .query_row("SELECT COUNT(*) FROM voice_names", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn merging_moves_the_first_voices_lines_to_the_second_and_drops_its_name() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        let id = spoken_meeting(&mut s);
        s.set_voice_name(id, 1, Some("Aoife")).unwrap();
        s.set_voice_name(id, 2, Some("Priya")).unwrap();
        assert!(s.merge_voices(id, 1, 2).unwrap());
        let m = s.get(id).unwrap().unwrap();
        assert_eq!(m.voices, [None, Some(2), Some(2), None]);
        assert_eq!(m.voice_names.len(), 1);
        assert_eq!(m.voice_names[&2], "Priya");
        assert_eq!(m.turns, four_turns());
    }

    #[test]
    fn a_merge_that_names_no_real_pair_changes_nothing() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        let id = spoken_meeting(&mut s);
        for (from, into) in [(1, 1), (1, 5), (5, 1)] {
            assert!(s.merge_voices(id, from, into).is_err(), "{from} {into}");
        }
        assert_eq!(
            s.get(id).unwrap().unwrap().voices,
            [None, Some(1), Some(2), None]
        );
        assert!(!s.merge_voices(999, 1, 2).unwrap());
    }

    #[test]
    fn one_others_line_can_take_an_existing_speaker_or_go_back_to_others() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        let id = spoken_meeting(&mut s);
        assert!(s.set_turn_voice(id, 3, Some(2)).unwrap());
        assert_eq!(
            s.get(id).unwrap().unwrap().voices,
            [None, Some(1), Some(2), Some(2)]
        );
        assert!(s.set_turn_voice(id, 1, None).unwrap());
        let m = s.get(id).unwrap().unwrap();
        assert_eq!(m.voices, [None, None, Some(2), Some(2)]);
        assert_eq!(m.turns, four_turns());
        assert_eq!(m.voices.len(), m.turns.len());
    }

    #[test]
    fn a_line_that_cannot_take_a_voice_or_a_speaker_that_is_not_there_is_refused() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        let id = spoken_meeting(&mut s);
        // You's line, a line that is not there, a speaker nobody is.
        assert!(s.set_turn_voice(id, 0, Some(1)).is_err());
        assert!(s.set_turn_voice(id, 9, Some(1)).is_err());
        assert!(s.set_turn_voice(id, 3, Some(7)).is_err());
        assert_eq!(
            s.get(id).unwrap().unwrap().voices,
            [None, Some(1), Some(2), None]
        );
        assert!(!s.set_turn_voice(999, 0, None).unwrap());
    }

    #[test]
    fn a_line_moved_off_a_speakers_last_line_takes_the_speakers_name_with_it() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        let id = spoken_meeting(&mut s);
        s.set_voice_name(id, 1, Some("Aoife")).unwrap();
        s.set_turn_voice(id, 1, Some(2)).unwrap();
        assert!(s.get(id).unwrap().unwrap().voice_names.is_empty());
    }

    #[test]
    fn a_line_moved_to_a_new_speaker_takes_the_number_above_the_highest() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        let id = spoken_meeting(&mut s);
        assert_eq!(s.set_turn_new_voice(id, 3).unwrap(), Some(3));
        assert_eq!(
            s.get(id).unwrap().unwrap().voices,
            [None, Some(1), Some(2), Some(3)]
        );
        // Moved off a speaker's last line, that speaker's name goes.
        s.set_voice_name(id, 1, Some("Aoife")).unwrap();
        assert_eq!(s.set_turn_new_voice(id, 1).unwrap(), Some(4));
        assert!(s.get(id).unwrap().unwrap().voice_names.is_empty());
    }

    #[test]
    fn the_first_new_speaker_of_a_meeting_with_none_is_voice_one() {
        let mut s = store();
        let id = s.create(live(1_000, "Call")).unwrap();
        s.append_turns(id, &[turn(None, 0, "a"), turn(None, 1, "b")], &[])
            .unwrap();
        s.finish(id, 1).unwrap();
        assert_eq!(s.set_turn_new_voice(id, 1).unwrap(), Some(1));
        assert_eq!(s.get(id).unwrap().unwrap().voices, [None, Some(1)]);
    }

    #[test]
    fn a_new_speaker_is_refused_for_a_known_speaker_a_missing_line_and_past_the_last_number() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        let id = spoken_meeting(&mut s);
        assert!(s.set_turn_new_voice(id, 0).is_err());
        assert!(s.set_turn_new_voice(id, 9).is_err());
        assert_eq!(s.set_turn_new_voice(999, 0).unwrap(), None);
        let full = s.create(live(2_000, "Full")).unwrap();
        s.append_turns(
            full,
            &[turn(Some("Others"), 0, "a"), turn(Some("Others"), 1, "b")],
            &[Some(255), None],
        )
        .unwrap();
        assert!(s.set_turn_new_voice(full, 1).is_err());
        assert_eq!(s.get(full).unwrap().unwrap().voices, [Some(255), None]);
    }

    fn speaker(name: &str) -> Person {
        Person::Speaker(name.to_string())
    }

    fn voice(voice: u8, name: Option<&str>) -> Person {
        Person::Voice {
            voice,
            name: name.map(str::to_string),
        }
    }

    #[test]
    fn the_listing_names_voices_by_their_names_in_order_of_first_appearance() {
        let mut s = store();
        let id = s.create(live(1_000, "Call")).unwrap();
        s.append_turns(
            id,
            &[
                turn(Some("You"), 0, "a"),
                turn(Some("Others"), 1, "b"),
                turn(Some("Others"), 2, "c"),
                turn(Some("Others"), 3, "d"),
                turn(Some("Others"), 4, "e"),
                turn(None, 5, "f"),
            ],
            &[None, Some(2), Some(1), Some(2), None, None],
        )
        .unwrap();
        s.finish(id, 1).unwrap();
        s.set_voice_name(id, 1, Some("Priya")).unwrap();
        assert_eq!(
            s.list().unwrap()[0].people,
            [
                speaker("You"),
                voice(2, None),
                voice(1, Some("Priya")),
                speaker("Others"),
            ]
        );
    }

    #[test]
    fn each_voice_is_listed_once_whatever_it_is_named() {
        let mut s = store();
        let id = s.create(live(1_000, "Call")).unwrap();
        s.append_turns(
            id,
            &[turn(Some("Others"), 0, "a"), turn(Some("Others"), 1, "b")],
            &[Some(1), Some(2)],
        )
        .unwrap();
        s.finish(id, 1).unwrap();
        s.set_voice_name(id, 1, Some("Priya")).unwrap();
        s.set_voice_name(id, 2, Some("Priya")).unwrap();
        // Which of them are one person by name is the app's to say.
        assert_eq!(
            s.list().unwrap()[0].people,
            [voice(1, Some("Priya")), voice(2, Some("Priya"))]
        );
    }

    #[test]
    fn a_voice_beside_a_named_speaker_does_not_show() {
        let mut s = store();
        let id = s.create(live(1_000, "Call")).unwrap();
        s.append_turns(id, &[turn(Some("You"), 0, "a")], &[Some(1)])
            .unwrap();
        assert_eq!(s.list().unwrap()[0].people, [speaker("You")]);
    }

    #[test]
    fn a_file_recordings_unnamed_turns_and_others_can_take_a_voice_and_no_one_else() {
        assert!(can_take_voice(None));
        assert!(can_take_voice(Some("Others")));
        assert!(!can_take_voice(Some("You")));
        assert!(!can_take_voice(Some("Aoife Byrne")));
    }

    fn default_label(n: u8) -> String {
        format!("Speaker {n}")
    }

    fn name_voice(
        s: &mut SqliteMeetings,
        id: i64,
        voice: u8,
        name: Option<&str>,
    ) -> Option<VoiceNamed> {
        s.name_voice(id, voice, name, &default_label, &["You", "Others"])
            .unwrap()
    }

    #[test]
    fn naming_a_voice_renames_clears_and_says_what_it_was_and_is() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        let id = spoken_meeting(&mut s);
        assert_eq!(
            name_voice(&mut s, id, 2, Some(" Priya ")),
            Some(VoiceNamed::Renamed {
                old: "Speaker 2".into(),
                name: "Priya".into()
            })
        );
        assert_eq!(s.get(id).unwrap().unwrap().voice_names[&2], "Priya");
        assert_eq!(
            name_voice(&mut s, id, 2, None),
            Some(VoiceNamed::Cleared {
                old: "Priya".into(),
                label: "Speaker 2".into()
            })
        );
        assert!(s.get(id).unwrap().unwrap().voice_names.is_empty());
        assert_eq!(name_voice(&mut s, 999, 1, Some("x")), None);
        assert!(s.name_voice(id, 5, Some("x"), &default_label, &[]).is_err());
    }

    #[test]
    fn naming_a_voice_what_another_is_shown_as_merges_them_in_one_step() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        let id = spoken_meeting(&mut s);
        name_voice(&mut s, id, 1, Some("Aoife"));
        assert_eq!(
            name_voice(&mut s, id, 2, Some("aoife")),
            Some(VoiceNamed::Merged {
                old: "Speaker 2".into(),
                into: "Aoife".into()
            })
        );
        let m = s.get(id).unwrap().unwrap();
        assert_eq!(m.voices, [None, Some(1), Some(1), None]);
        assert_eq!(m.voice_names.len(), 1);
    }

    #[test]
    fn clearing_a_name_that_would_collide_merges_too() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        let id = spoken_meeting(&mut s);
        // Voice 1 is named "Speaker 2", the number voice 2 goes back to.
        s.set_voice_name(id, 1, Some("Speaker 2")).unwrap();
        name_voice(&mut s, id, 2, Some("Priya"));
        assert_eq!(
            name_voice(&mut s, id, 2, None),
            Some(VoiceNamed::Merged {
                old: "Priya".into(),
                into: "Speaker 2".into()
            })
        );
        assert_eq!(
            s.get(id).unwrap().unwrap().voices,
            [None, Some(1), Some(1), None]
        );
    }

    #[test]
    fn a_name_that_is_another_kind_of_speakers_is_refused_and_changes_nothing() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        let id = s.create(live(0, "")).unwrap();
        let turns = [
            turn(Some("Aoife Byrne"), 0, "a"),
            turn(Some("Others"), 1_000, "b"),
        ];
        s.append_turns(id, &turns, &[None, Some(1)]).unwrap();
        s.finish(id, 1).unwrap();
        for name in ["you", "OTHERS", "aoife byrne", " Aoife  Byrne "] {
            assert_eq!(
                name_voice(&mut s, id, 1, Some(name)),
                Some(VoiceNamed::Reserved),
                "{name}"
            );
        }
        assert!(s.get(id).unwrap().unwrap().voice_names.is_empty());
    }

    #[test]
    fn a_correction_writes_one_turns_text_and_never_the_voices() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        let id = spoken_meeting(&mut s);
        name_voice(&mut s, id, 2, Some("Priya"));
        // A reader took the meeting before a merge landed...
        let stale = s.get(id).unwrap().unwrap();
        assert_eq!(stale.voices, [None, Some(1), Some(2), None]);
        s.merge_voices(id, 1, 2).unwrap();
        // ...and its correction is written after it.
        assert!(s.set_turn_text(id, 3, "Right, then.").unwrap());
        let m = s.get(id).unwrap().unwrap();
        assert_eq!(m.turns[3].text, "Right, then.");
        assert_eq!(m.turns[3].speaker.as_deref(), Some("Others"));
        assert_eq!(m.voices, [None, Some(2), Some(2), None]);
        assert_eq!(m.voice_names[&2], "Priya");
        assert!(s.set_turn_text(id, 9, "x").is_err());
        assert!(!s.set_turn_text(999, 0, "x").unwrap());
        // A turn with a voice keeps it when its words are corrected.
        assert!(s.set_turn_text(id, 1, "Hi, then.").unwrap());
        let m = s.get(id).unwrap().unwrap();
        assert_eq!(m.turns[1].text, "Hi, then.");
        assert_eq!(m.voices, [None, Some(2), Some(2), None]);
    }

    #[test]
    fn a_correction_leaves_the_old_words_out_of_the_write_ahead_log() {
        let path = temp_db("scrub");
        let mut s = SqliteMeetings::open(&path).unwrap();
        let id = s.create(live(0, "")).unwrap();
        s.append_turns(id, &[turn(Some("You"), 0, "the old secret words")], &[])
            .unwrap();
        assert!(s.set_turn_text(id, 0, "new").unwrap());
        let wal = path.with_file_name("meetings.sqlite-wal");
        let size = std::fs::metadata(&wal).map(|m| m.len()).unwrap_or(0);
        assert_eq!(size, 0, "the write-ahead log is emptied");
    }

    #[test]
    fn a_meeting_that_has_not_ended_cannot_have_its_speakers_changed() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        let id = s.create(live(0, "")).unwrap();
        s.append_turns(id, &four_turns(), &[None, Some(1), Some(2), None])
            .unwrap();
        assert!(s
            .name_voice(id, 1, Some("Aoife"), &default_label, &["You"])
            .is_err());
        assert!(s.set_turn_new_voice(id, 3).is_err());
        assert!(s.set_turn_voice(id, 3, Some(1)).is_err());
        assert!(s.merge_voices(id, 1, 2).is_err());
        let m = s.get(id).unwrap().unwrap();
        assert_eq!(m.voices, [None, Some(1), Some(2), None]);
        assert!(m.voice_names.is_empty());
        // Once it has ended, the same change is made.
        s.finish(id, 1).unwrap();
        assert_eq!(s.set_turn_new_voice(id, 3).unwrap(), Some(3));
    }

    const DAY: u64 = 86_400_000;

    /// Three meetings: 1 Dec 45 min with Ann and the person, a summary and
    /// notes; 2 Dec 10 min with a voice the person named Carol; 3 Dec, still
    /// going, with no one named. Returns their ids in that order.
    fn search_library(s: &mut SqliteMeetings) -> [i64; 3] {
        let dec1 = 20_788 * DAY;
        let a = s.create(live(dec1, "Budget call")).unwrap();
        s.append_turns(
            a,
            &[
                turn(Some("Ann Lee"), 0, "The roadmap slipped"),
                turn(Some("You"), 1, "ok"),
            ],
            &[],
        )
        .unwrap();
        s.set_notes(a, "ping finance").unwrap();
        s.set_summary(a, &summary()).unwrap();
        s.finish(a, dec1 + 45 * 60_000).unwrap();
        let b = s.create(live(dec1 + DAY, "Standup")).unwrap();
        s.append_turns(
            b,
            &[
                turn(Some("Others"), 0, "all good"),
                turn(Some("You"), 1, "yes"),
            ],
            &[Some(1), None],
        )
        .unwrap();
        s.finish(b, dec1 + DAY + 10 * 60_000).unwrap();
        s.set_voice_name(b, 1, Some("Carol")).unwrap();
        let c = s.create(live(dec1 + 2 * DAY, "")).unwrap();
        [a, b, c]
    }

    fn found(s: &SqliteMeetings, query: &str) -> Vec<i64> {
        let mut ids: Vec<i64> = s
            .search(&MeetingQuery::parse(query), 0)
            .unwrap()
            .iter()
            .map(|l| l.id)
            .collect();
        ids.sort_unstable();
        ids
    }

    #[test]
    fn search_finds_a_meeting_by_title_summary_notes_transcript_and_speaker() {
        let mut s = store();
        let [a, b, _] = search_library(&mut s);
        assert_eq!(found(&s, "budget"), [a], "title");
        assert_eq!(found(&s, "launch moves"), [a], "summary key point");
        assert_eq!(found(&s, "draft"), [a], "summary action item");
        assert_eq!(found(&s, "FINANCE"), [a], "notes, any case");
        assert_eq!(found(&s, "roadmap"), [a], "transcript");
        assert_eq!(found(&s, "good"), [b], "transcript of another");
        assert_eq!(found(&s, "ann"), [a], "speaker name");
        assert_eq!(found(&s, "carol"), [b], "a name given to a voice");
    }

    #[test]
    fn search_ands_words_and_keeps_a_phrase_together() {
        let mut s = store();
        let [a, ..] = search_library(&mut s);
        assert_eq!(found(&s, "budget roadmap finance"), [a]);
        assert_eq!(found(&s, "budget standup"), Vec::<i64>::new());
        assert_eq!(found(&s, r#""roadmap slipped""#), [a]);
        assert_eq!(found(&s, r#""slipped roadmap""#), Vec::<i64>::new());
    }

    #[test]
    fn search_filters_by_speaker_with_day_and_length() {
        let mut s = store();
        let [a, b, c] = search_library(&mut s);
        assert_eq!(found(&s, "speaker:ann"), [a]);
        assert_eq!(found(&s, "speaker:you"), [a, b]);
        assert_eq!(found(&s, "with:you"), Vec::<i64>::new());
        assert_eq!(found(&s, "with:carol"), [b]);
        assert_eq!(found(&s, "after:2026-12-02"), [b, c]);
        assert_eq!(found(&s, "before:2026-12-02"), [a]);
        assert_eq!(found(&s, "after:2026-12-02 before:2026-12-03"), [b]);
        assert_eq!(found(&s, "longer:30"), [a]);
        assert_eq!(
            found(&s, "shorter:30"),
            [b],
            "a meeting with no end has no length"
        );
        assert_eq!(found(&s, "speaker:you roadmap longer:30"), [a]);
    }

    #[test]
    fn folders_lists_each_meetings_folder_newest_first_and_skips_the_unfiled() {
        let mut s = store();
        let [a, b, c] = search_library(&mut s);
        assert!(s.folders().unwrap().is_empty());
        s.set_folder(a, Some("Clients")).unwrap();
        s.set_folder(c, Some("clients")).unwrap();
        assert_eq!(
            s.folders().unwrap(),
            [(c, "clients".to_string()), (a, "Clients".to_string())]
        );
        s.set_folder(a, None).unwrap();
        assert_eq!(s.folders().unwrap(), [(c, "clients".to_string())]);
        assert_eq!(s.get(b).unwrap().unwrap().folder, None);
    }

    #[test]
    fn search_filters_by_folder_with_the_other_filters() {
        let mut s = store();
        let [a, b, c] = search_library(&mut s);
        s.set_folder(a, Some("Clients")).unwrap();
        s.set_folder(b, Some("Team A")).unwrap();
        assert_eq!(found(&s, "folder:clients"), [a]);
        assert_eq!(found(&s, r#"folder:"team a""#), [b]);
        assert_eq!(found(&s, "folder:client"), Vec::<i64>::new());
        assert_eq!(found(&s, "folder:clients roadmap"), [a]);
        assert_eq!(found(&s, "folder:clients standup"), Vec::<i64>::new());
        s.set_folder(c, Some("clients")).unwrap();
        assert_eq!(found(&s, "folder:CLIENTS"), [a, c]);
        s.set_folder(a, None).unwrap();
        assert_eq!(found(&s, "folder:clients"), [c], "it left the folder");
    }

    #[test]
    fn search_skips_an_unreadable_summary_and_still_finds_the_rest() {
        let mut s = store();
        let [a, b, _] = search_library(&mut s);
        s.conn
            .execute(
                "UPDATE meetings SET summary_json = 'not json' WHERE id = ?1",
                params![a],
            )
            .unwrap();
        assert_eq!(found(&s, "standup"), [b], "the others are found");
        assert_eq!(
            found(&s, "budget roadmap"),
            [a],
            "the meeting's other words still count"
        );
        assert_eq!(
            found(&s, "launch"),
            Vec::<i64>::new(),
            "its summary is not read"
        );
    }

    #[test]
    fn search_with_no_conditions_lists_everything_and_a_miss_lists_nothing() {
        let mut s = store();
        let ids = search_library(&mut s);
        let all: Vec<i64> = s.list().unwrap().iter().map(|l| l.id).collect();
        let listed = s.search(&MeetingQuery::parse("  "), 0).unwrap();
        assert_eq!(listed.iter().map(|l| l.id).collect::<Vec<_>>(), all);
        assert_eq!(all.len(), ids.len());
        assert_eq!(found(&s, "zebra"), Vec::<i64>::new());
        assert_eq!(found(&s, "speaker:zebra"), Vec::<i64>::new());
    }

    #[test]
    fn search_reads_days_in_the_persons_offset() {
        let mut s = store();
        let [a, ..] = search_library(&mut s);
        // `a` started at 00:00 UTC on 1 Dec: still 30 Nov five hours west.
        let q = MeetingQuery::parse("before:2026-12-01");
        assert_eq!(s.search(&q, -300).unwrap()[0].id, a);
        assert!(s.search(&q, 0).unwrap().is_empty());
    }

    /// What the library was at `db_version` 3: names, no Trash.
    const SCHEMA_V3: &str = "
        CREATE TABLE meetings (
            id INTEGER PRIMARY KEY AUTOINCREMENT, started INTEGER NOT NULL,
            ended INTEGER, title TEXT NOT NULL, origin TEXT NOT NULL,
            file_name TEXT, folder TEXT, notes TEXT NOT NULL DEFAULT '',
            summary_json TEXT
        );
        CREATE TABLE turns (
            meeting_id INTEGER NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
            idx INTEGER NOT NULL, speaker TEXT, start_ms INTEGER NOT NULL,
            end_ms INTEGER NOT NULL, text TEXT NOT NULL, voice INTEGER,
            PRIMARY KEY (meeting_id, idx)
        );
        CREATE TABLE voice_names (
            meeting_id INTEGER NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
            voice INTEGER NOT NULL, name TEXT NOT NULL,
            PRIMARY KEY (meeting_id, voice)
        );
        CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT);
        INSERT INTO meta (key, value) VALUES ('db_version', '3');
        INSERT INTO meetings (id, started, title, origin, folder, notes)
            VALUES (7, 100, 'Old', 'live', 'Clients', 'my notes');
        INSERT INTO turns VALUES (7, 0, 'Others', 0, 1000, 'hello', 1);
        INSERT INTO voice_names VALUES (7, 1, 'Priya');
    ";

    #[test]
    fn a_library_at_version_3_keeps_its_rows_and_gains_the_trash() {
        let path = temp_db("v3");
        Connection::open(&path)
            .unwrap()
            .execute_batch(SCHEMA_V3)
            .unwrap();
        {
            let mut s = SqliteMeetings::open(&path).unwrap();
            let m = s.get(7).unwrap().unwrap();
            assert_eq!(m.title, "Old");
            assert_eq!(m.notes, "my notes");
            assert_eq!(m.folder.as_deref(), Some("Clients"));
            assert_eq!(m.turns.len(), 1);
            assert_eq!(m.voice_names[&1], "Priya");
            assert!(s.trash(0).unwrap().is_empty());
            s.delete(7, 5).unwrap();
            assert!(s.list().unwrap().is_empty());
        }
        assert_eq!(version_of(&path), DB_VERSION);
        assert_ne!(DB_VERSION, "3");
        let mut s = SqliteMeetings::open(&path).unwrap();
        assert_eq!(s.trash(5).unwrap().len(), 1);
        assert!(s.restore(7).unwrap());
        assert_eq!(s.get(7).unwrap().unwrap().turns.len(), 1);
        drop(s);
        // The forgotten connection still holds its files open, and Windows
        // will not remove an open file, so the folder may outlive the test.
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// Three filed, spoken, noted meetings, the first two in a folder.
    fn trash_library(s: &mut SqliteMeetings) -> [i64; 3] {
        let ids = [
            s.create(live(1_000, "Budget")).unwrap(),
            s.create(live(2_000, "Hiring")).unwrap(),
            s.create(live(3_000, "Planning")).unwrap(),
        ];
        for id in ids {
            s.append_turns(id, &[turn(Some("You"), 0, "unicorn roadmap")], &[])
                .unwrap();
            s.finish(id, 9_000).unwrap();
            s.set_notes(id, "my notes").unwrap();
            s.set_summary(id, &summary()).unwrap();
        }
        s.set_folder(ids[0], Some("Only trashed")).unwrap();
        s.set_folder(ids[1], Some("Kept")).unwrap();
        ids
    }

    #[test]
    fn a_trashed_meeting_is_left_out_of_list_search_folders_and_get() {
        let mut s = store();
        let [a, b, c] = trash_library(&mut s);
        s.delete(a, 10).unwrap();
        let ids: Vec<i64> = s.list().unwrap().iter().map(|l| l.id).collect();
        assert_eq!(ids, [c, b]);
        assert_eq!(found(&s, "unicorn"), [b, c]);
        assert_eq!(found(&s, "Budget"), Vec::<i64>::new());
        assert_eq!(found(&s, ""), [b, c]);
        assert_eq!(found(&s, "folder:\"Only trashed\""), Vec::<i64>::new());
        assert_eq!(s.folders().unwrap(), [(b, "Kept".to_string())]);
        assert_eq!(s.get(a).unwrap(), None);
        // Deleting it again changes nothing, not even when it went.
        s.delete(a, 99).unwrap();
        assert_eq!(s.trash(99).unwrap()[0].deleted_ms, 10);
    }

    #[test]
    fn a_restored_meeting_comes_back_with_its_turns_notes_and_summary() {
        let mut s = store();
        let [a, ..] = trash_library(&mut s);
        let before = s.get(a).unwrap().unwrap();
        s.delete(a, 10).unwrap();
        assert!(s.restore(a).unwrap());
        assert_eq!(s.get(a).unwrap().unwrap(), before);
        assert!(s.trash(10).unwrap().is_empty());
        assert!(s.list().unwrap().iter().any(|l| l.id == a));
        // Restoring what is not in the Trash, or not there, is refused.
        assert!(!s.restore(a).unwrap());
        assert!(!s.restore(999).unwrap());
    }

    #[test]
    fn the_trash_lists_the_most_recently_deleted_first_with_days_left() {
        let mut s = store();
        let [a, b, c] = trash_library(&mut s);
        s.delete(b, 100).unwrap();
        s.delete(a, 100 + 2 * DAY).unwrap();
        let now = 100 + 3 * DAY;
        let trash = s.trash(now).unwrap();
        let seen: Vec<(i64, u32)> = trash.iter().map(|t| (t.id, t.days_left)).collect();
        assert_eq!(seen, [(a, 29), (b, 27)]);
        assert_eq!(trash[0].title, "Budget");
        assert_eq!(trash[0].started_ms, 1_000);
        assert!(!seen.iter().any(|(id, _)| *id == c));
    }

    #[test]
    fn a_purge_erases_only_meetings_past_the_cutoff_and_their_turns() {
        let mut s = store();
        let [a, b, c] = trash_library(&mut s);
        s.delete(a, 1_000).unwrap();
        s.delete(b, 2_000).unwrap();
        // c stays in the library.
        assert_eq!(s.purge_trash(1_999).unwrap(), 1);
        let left: Vec<i64> = s.trash(2_000).unwrap().iter().map(|t| t.id).collect();
        assert_eq!(left, [b]);
        let rows = |table: &str, id: i64| -> i64 {
            s.conn
                .query_row(
                    &format!("SELECT COUNT(*) FROM {table} WHERE meeting_id = ?1"),
                    params![id],
                    |r| r.get(0),
                )
                .unwrap()
        };
        assert_eq!(rows("turns", a), 0);
        assert_eq!(rows("turns", b), 1);
        assert_eq!(rows("turns", c), 1);
        // The cutoff itself is erased: a meeting due at that moment is due.
        assert_eq!(s.purge_trash(2_000).unwrap(), 1);
        assert!(s.trash(2_000).unwrap().is_empty());
        assert!(s.get(c).unwrap().is_some());
        // Nothing to purge is not an error.
        assert_eq!(s.purge_trash(u64::MAX).unwrap(), 0);
    }

    #[test]
    fn a_meetings_whereabouts_say_its_start_and_whether_it_is_in_the_trash() {
        let mut s = store();
        let [a, b, _] = trash_library(&mut s);
        assert_eq!(
            s.whereabouts(a).unwrap(),
            Some(Whereabouts {
                started_ms: 1_000,
                in_trash: false
            })
        );
        s.delete(b, 5).unwrap();
        assert_eq!(
            s.whereabouts(b).unwrap(),
            Some(Whereabouts {
                started_ms: 2_000,
                in_trash: true
            })
        );
        s.delete_forever(b).unwrap();
        assert_eq!(s.whereabouts(b).unwrap(), None, "erased for good");
        assert_eq!(s.whereabouts(999).unwrap(), None, "never kept");
    }

    #[test]
    fn delete_forever_erases_in_or_out_of_the_trash_and_empty_trash_erases_all() {
        let mut s = store();
        let [a, b, c] = trash_library(&mut s);
        s.delete(a, 1).unwrap();
        s.delete_forever(a).unwrap();
        assert!(s.trash(1).unwrap().is_empty());
        s.delete_forever(b).unwrap();
        assert_eq!(s.list().unwrap().len(), 1);
        s.delete_forever(b).unwrap();
        s.delete(c, 2).unwrap();
        assert_eq!(s.empty_trash().unwrap(), 1);
        assert!(s.trash(2).unwrap().is_empty());
        let turns: i64 = s
            .conn
            .query_row("SELECT COUNT(*) FROM turns", [], |r| r.get(0))
            .unwrap();
        assert_eq!(turns, 0);
        assert_eq!(s.empty_trash().unwrap(), 0);
    }

    #[test]
    fn a_purge_leaves_the_erased_words_out_of_the_write_ahead_log() {
        let path = temp_db("purge-wal");
        {
            let mut s = SqliteMeetings::open(&path).unwrap();
            let id = s.create(live(0, "")).unwrap();
            s.append_turns(id, &[turn(None, 0, "zebracorn-secret")], &[])
                .unwrap();
            s.delete(id, 1).unwrap();
            s.purge_trash(1).unwrap();
            let wal = std::fs::read(path.with_extension("sqlite-wal")).unwrap_or_default();
            assert!(!String::from_utf8_lossy(&wal).contains("zebracorn-secret"));
        }
        // The forgotten connection still holds its files open, and Windows
        // will not remove an open file, so the folder may outlive the test.
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn edits_to_a_trashed_meeting_are_kept_and_come_back_with_it() {
        let mut s = store();
        let a = s.create(live(0, "")).unwrap();
        s.delete(a, 5).unwrap();
        assert!(s.set_summary(a, &summary()).unwrap());
        assert!(s.set_notes(a, "late notes").unwrap());
        assert!(s.restore(a).unwrap());
        let m = s.get(a).unwrap().unwrap();
        assert!(m.summary.is_some());
        assert_eq!(m.notes, "late notes");
    }

    #[test]
    fn opening_a_version_3_library_makes_the_trash_index() {
        let path = temp_db("v3-index");
        Connection::open(&path)
            .unwrap()
            .execute_batch(SCHEMA_V3)
            .unwrap();
        let s = SqliteMeetings::open(&path).unwrap();
        let named: i64 = s
            .conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'meetings_deleted'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(named, 1);
        drop(s);
        // The forgotten connection still holds its files open, and Windows
        // will not remove an open file, so the folder may outlive the test.
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn migrating_again_still_adds_every_column_and_the_index() {
        // `turns.voice` is already there but the library is stamped as if it
        // were not: the later column and the index are still made.
        let path = temp_db("dup");
        Connection::open(&path)
            .unwrap()
            .execute_batch(SCHEMA_V3)
            .unwrap();
        let conn = Connection::open(&path).unwrap();
        SqliteMeetings::migrate(&conn).unwrap();
        SqliteMeetings::migrate(&conn).unwrap();
        let has: bool = conn
            .query_row(
                "SELECT COUNT(*) > 0 FROM pragma_table_info('meetings') WHERE name = 'deleted'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(has);
        add_column(&conn, "meetings", "deleted", "INTEGER").unwrap();
        drop(conn);
        // The forgotten connection still holds its files open, and Windows
        // will not remove an open file, so the folder may outlive the test.
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_meeting_that_fails_to_keep_whole_is_erased_not_trashed() {
        let mut s = store();
        s.conn
            .execute_batch(
                "CREATE TRIGGER no_end BEFORE UPDATE OF ended ON meetings
                 BEGIN SELECT RAISE(ABORT, 'forced'); END;",
            )
            .unwrap();
        let result = keep_whole(&mut s, live(0, "x"), &three_turns(), &[], 9);
        assert!(result.is_err());
        let rows = |sql: &str| -> i64 { s.conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(rows("SELECT COUNT(*) FROM meetings"), 0);
        assert_eq!(rows("SELECT COUNT(*) FROM turns"), 0);
        assert!(s.trash(0).unwrap().is_empty());
    }

    #[test]
    fn opening_clears_erased_words_an_earlier_exit_left_in_the_log() {
        let path = temp_db("open-scrub");
        {
            let s = SqliteMeetings::open(&path).unwrap();
            s.conn.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
            s.conn
                .execute(
                    "INSERT INTO meetings (started, title, origin) VALUES (0, 'zebracorn-title', 'live')",
                    [],
                )
                .unwrap();
            s.conn.execute("DELETE FROM meetings", []).unwrap();
            // The process dies here: the connection never closes, so nothing
            // checkpoints the log.
            std::mem::forget(s);
        }
        let wal_path = path.with_extension("sqlite-wal");
        let before = std::fs::read(&wal_path).unwrap_or_default();
        assert!(String::from_utf8_lossy(&before).contains("zebracorn-title"));
        drop(SqliteMeetings::open(&path).unwrap());
        let after = std::fs::read(&wal_path).unwrap_or_default();
        assert!(!String::from_utf8_lossy(&after).contains("zebracorn-title"));
        // The forgotten connection still holds its files open, and Windows
        // will not remove an open file, so the folder may outlive the test.
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_library_has_one_random_id_that_stays_and_kept_ids_are_the_finished_meetings() {
        let mut store = SqliteMeetings::in_memory().unwrap();
        let id = store.library_id().unwrap();
        assert_eq!(id.len(), 32);
        assert!(id.chars().all(|c| c.is_ascii_hexdigit()), "{id}");
        assert_eq!(store.library_id().unwrap(), id);
        assert_ne!(
            SqliteMeetings::in_memory().unwrap().library_id().unwrap(),
            id
        );

        let new = |started_ms| NewMeeting {
            started_ms,
            title: String::new(),
            origin: Origin::Live,
            folder: None,
            cut_short: false,
            voices_lost: None,
        };
        let (first, second, running) = (
            store.create(new(1)).unwrap(),
            store.create(new(2)).unwrap(),
            store.create(new(3)).unwrap(),
        );
        store.finish(second, 10).unwrap();
        store.finish(first, 10).unwrap();
        assert_eq!(store.kept_ids().unwrap(), [first, second]);
        assert!(!store.kept_ids().unwrap().contains(&running));
        // A meeting in the Trash is not one to visit.
        store.delete(first, 20).unwrap();
        assert_eq!(store.kept_ids().unwrap(), [second]);
    }
}
