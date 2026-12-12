//! Metadata cache for instant cold start (NFR-1). Disposable by design:
//! anything wrong with it is fixed by deleting and rebuilding. No audio,
//! no tokens, no secrets (NFR-6).

use crate::lyrics::{LyricLine, Lyrics};
use crate::model::*;
use rusqlite::{Connection, ErrorCode, OpenFlags, params};
use std::borrow::Cow;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const SCHEMA_VERSION: i64 = 2;

/// Artists are one column, joined by a byte that cannot occur in a name.
const ARTIST_SEP: char = '\u{1}';
const ARTIST_SEP_STR: &str = "\u{1}";
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
const READ_ONLY_BUSY_TIMEOUT: Duration = Duration::from_millis(100);
/// Negative lyrics cache TTL (7 days) so tracks without lyrics are not re-queried
/// every replay while still allowing newly added LRCLIB entries to appear later.
const NEGATIVE_LYRICS_TTL_SECS: u64 = 7 * 24 * 60 * 60;

#[derive(Debug, thiserror::Error)]
pub enum CacheError {
    #[error("cache database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

pub struct Cache {
    conn: Connection,
}

impl Cache {
    pub fn open_in_memory() -> Result<Self, CacheError> {
        let conn = Connection::open_in_memory()?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        let c = Self { conn };
        c.migrate()?;
        Ok(c)
    }

    /// Opens an existing cache database in read-only mode without running
    /// migrations or write pragmas, preventing writer lock contention on both
    /// Linux and Windows. Uses a short busy timeout so best-effort UI preloads
    /// never stall the terminal on transient locks.
    pub fn open_read_only(path: &std::path::Path) -> Result<Self, CacheError> {
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(READ_ONLY_BUSY_TIMEOUT)?;
        let _ = conn.execute_batch(
            "PRAGMA query_only = ON;
             PRAGMA temp_store = MEMORY;
             PRAGMA cache_size = -2000;",
        );
        Ok(Self { conn })
    }

    /// Opens, or rebuilds from scratch only when the file is corrupt or not a
    /// valid SQLite database. Transient lock contention (`SQLITE_BUSY`) is
    /// surfaced as an error instead of deleting the database (which also stores
    /// `downloaded_tracks`).
    pub fn open(path: &std::path::Path) -> Result<Self, CacheError> {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }

        let fresh = |p: &std::path::Path| -> Result<Self, CacheError> {
            let conn = Connection::open(p)?;
            conn.busy_timeout(BUSY_TIMEOUT)?;
            let c = Self { conn };
            c.migrate()?;
            Ok(c)
        };

        match fresh(path) {
            Ok(c) => Ok(c),
            Err(e) if is_corrupt_error(&e) => {
                // Corrupt or non-database file: remove DB plus WAL/SHM sidecars and rebuild.
                tracing::warn!(error = %e, "cache file corrupt, rebuilding");
                remove_sqlite_files(path);
                fresh(path)
            }
            Err(e) => Err(e),
        }
    }

    fn migrate(&self) -> Result<(), CacheError> {
        // Non-writing connection pragmas first.
        self.conn.execute_batch(
            "PRAGMA synchronous = NORMAL;
             PRAGMA temp_store = MEMORY;
             PRAGMA cache_size = -2000;",
        )?;

        let current_version: i64 = self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if current_version == SCHEMA_VERSION {
            return Ok(());
        }

        self.conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             BEGIN IMMEDIATE;
             CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS playlists (
                id TEXT PRIMARY KEY, title TEXT NOT NULL, description TEXT,
                track_count INTEGER, privacy TEXT NOT NULL, thumbnail_url TEXT,
                is_system INTEGER NOT NULL, sort INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS tracks (
                video_id TEXT NOT NULL, set_video_id TEXT, title TEXT NOT NULL,
                artists TEXT NOT NULL, album TEXT, duration INTEGER NOT NULL,
                thumbnail_url TEXT, is_explicit INTEGER NOT NULL,
                playlist_id TEXT, sort INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS tracks_by_playlist ON tracks(playlist_id, sort);
             CREATE TABLE IF NOT EXISTS downloaded_tracks (
                video_id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                artists TEXT NOT NULL,
                album TEXT,
                duration_secs INTEGER NOT NULL,
                thumbnail_url TEXT,
                file_path TEXT NOT NULL,
                file_size_bytes INTEGER NOT NULL,
                downloaded_at INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS idx_downloaded_at ON downloaded_tracks (downloaded_at DESC);
             CREATE TABLE IF NOT EXISTS lyrics (
                video_id TEXT PRIMARY KEY,
                synced INTEGER NOT NULL,
                source TEXT NOT NULL,
                content TEXT NOT NULL,
                fetched_at INTEGER NOT NULL);
             COMMIT;",
        )?;
        self.conn.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('schema', ?1)",
            params![SCHEMA_VERSION.to_string()],
        )?;
        self.conn
            .execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))?;
        Ok(())
    }

    pub fn save_playlists(&self, playlists: &[Playlist]) -> Result<(), CacheError> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM playlists", [])?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO playlists
                 (id, title, description, track_count, privacy, thumbnail_url, is_system, sort)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?;
            for (i, p) in playlists.iter().enumerate() {
                stmt.execute(params![
                    p.id.as_str(),
                    p.title,
                    p.description,
                    p.track_count,
                    privacy_to_str(p.privacy),
                    p.thumbnail_url,
                    p.is_system as i64,
                    i as i64,
                ])?;
            }
        }
        // Tracks are keyed per playlist id while this table is wiped and
        // rewritten, so a playlist that left the library would keep its rows
        // forever. Library songs have a NULL playlist_id and are not touched.
        tx.execute(
            "DELETE FROM tracks
             WHERE playlist_id IS NOT NULL
               AND NOT EXISTS (SELECT 1 FROM playlists WHERE playlists.id = tracks.playlist_id)",
            [],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn load_playlists(&self) -> Result<Vec<Playlist>, CacheError> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, title, description, track_count, privacy, thumbnail_url, is_system
             FROM playlists ORDER BY sort",
        )?;
        let rows = stmt.query_map([], |r| {
            let privacy_str = r.get_ref(4)?.as_str().unwrap_or("");
            Ok(Playlist {
                id: PlaylistId::from(r.get::<_, String>(0)?),
                title: r.get(1)?,
                description: r.get(2)?,
                track_count: r.get(3)?,
                privacy: privacy_from_str(privacy_str),
                thumbnail_url: r.get(5)?,
                is_system: r.get::<_, i64>(6)? != 0,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Replaces the cached rows for one playlist, leaving other playlists and
    /// the library songs alone.
    pub fn save_playlist_tracks(
        &self,
        playlist_id: &PlaylistId,
        tracks: &[Track],
    ) -> Result<(), CacheError> {
        self.replace_tracks(Some(playlist_id.as_str()), tracks)
    }

    pub fn load_playlist_tracks(&self, playlist_id: &PlaylistId) -> Result<Vec<Track>, CacheError> {
        self.select_tracks(Some(playlist_id.as_str()))
    }

    /// Library songs are the rows with no playlist.
    pub fn save_library_songs(&self, tracks: &[Track]) -> Result<(), CacheError> {
        self.replace_tracks(None, tracks)
    }

    pub fn load_library_songs(&self) -> Result<Vec<Track>, CacheError> {
        self.select_tracks(None)
    }

    pub fn save_downloaded_track(&self, track: &DownloadedTrack) -> Result<(), CacheError> {
        let artists = join_artists(&track.artists);
        let mut stmt = self.conn.prepare_cached(
            "INSERT OR REPLACE INTO downloaded_tracks
             (video_id, title, artists, album, duration_secs, thumbnail_url, file_path, file_size_bytes, downloaded_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )?;
        stmt.execute(params![
            track.video_id.as_str(),
            track.title,
            artists.as_ref(),
            track.album,
            track.duration_secs as i64,
            track.thumbnail_url,
            track.file_path,
            track.file_size_bytes as i64,
            track.downloaded_at as i64,
        ])?;
        Ok(())
    }

    pub fn remove_downloaded_track(&self, video_id: &VideoId) -> Result<(), CacheError> {
        let mut stmt = self
            .conn
            .prepare_cached("DELETE FROM downloaded_tracks WHERE video_id = ?1")?;
        stmt.execute(params![video_id.as_str()])?;
        Ok(())
    }

    pub fn get_downloaded_tracks(&self) -> Result<Vec<DownloadedTrack>, CacheError> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT video_id, title, artists, album, duration_secs, thumbnail_url, file_path, file_size_bytes, downloaded_at
             FROM downloaded_tracks ORDER BY downloaded_at DESC",
        )?;
        let rows = stmt.query_map([], |r| {
            let artists = r.get_ref(2)?.as_str().unwrap_or("");
            Ok(DownloadedTrack {
                video_id: VideoId::from(r.get::<_, String>(0)?),
                title: r.get(1)?,
                artists: split_artists(artists),
                album: r.get(3)?,
                duration_secs: r.get::<_, i64>(4)?.max(0) as u64,
                thumbnail_url: r.get(5)?,
                file_path: r.get(6)?,
                file_size_bytes: r.get::<_, i64>(7)?.max(0) as u64,
                downloaded_at: r.get::<_, i64>(8)?.max(0) as u64,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn is_track_downloaded(&self, video_id: &VideoId) -> Result<bool, CacheError> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM downloaded_tracks WHERE video_id = ?1)")?;
        let exists: i64 = stmt.query_row(params![video_id.as_str()], |r| r.get(0))?;
        Ok(exists != 0)
    }

    /// Persist lyrics (including precomputed romanized readings) or a negative
    /// miss marker so offline playback and replays show lyrics instantly.
    pub fn save_lyrics(
        &self,
        video_id: &VideoId,
        lyrics: Option<&Lyrics>,
    ) -> Result<(), CacheError> {
        let now = unix_now_secs() as i64;
        let mut stmt = self.conn.prepare_cached(
            "INSERT OR REPLACE INTO lyrics (video_id, synced, source, content, fetched_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        match lyrics {
            Some(l) => {
                let encoded: Vec<(Option<u64>, &str, Option<&str>)> = l
                    .lines
                    .iter()
                    .map(|line| (line.time_ms, line.text.as_str(), line.reading()))
                    .collect();
                let content = serde_json::to_string(&encoded).unwrap_or_default();
                stmt.execute(params![
                    video_id.as_str(),
                    i64::from(l.synced),
                    l.source,
                    content,
                    now,
                ])?;
            }
            None => {
                stmt.execute(params![video_id.as_str(), -1i64, "", "", now])?;
            }
        }
        Ok(())
    }

    /// Load cached lyrics for `video_id`.
    /// - `Ok(None)`: cache miss (or expired negative cache entry).
    /// - `Ok(Some(None))`: fresh negative cache hit (no lyrics available).
    /// - `Ok(Some(Some(lyrics)))`: cached lyrics ready for instant display.
    pub fn load_lyrics(&self, video_id: &VideoId) -> Result<Option<Option<Lyrics>>, CacheError> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT synced, source, content, fetched_at FROM lyrics WHERE video_id = ?1",
        )?;
        let row: Option<(i64, String, String, i64)> = match stmt
            .query_row(params![video_id.as_str()], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            }) {
            Ok(v) => Some(v),
            Err(rusqlite::Error::QueryReturnedNoRows) => None,
            Err(e) => return Err(e.into()),
        };
        let Some((synced, source, content, fetched_at)) = row else {
            return Ok(None);
        };
        if synced < 0 {
            let age = unix_now_secs().saturating_sub(fetched_at.max(0) as u64);
            return if age < NEGATIVE_LYRICS_TTL_SECS {
                Ok(Some(None))
            } else {
                Ok(None)
            };
        }
        let Ok(decoded) =
            serde_json::from_str::<Vec<(Option<u64>, String, Option<String>)>>(&content)
        else {
            return Ok(None);
        };
        let lines = decoded
            .into_iter()
            .map(|(time_ms, text, reading)| LyricLine::from_parts(time_ms, text, reading))
            .collect();
        Ok(Some(Some(Lyrics {
            lines,
            synced: synced != 0,
            source,
        })))
    }

    pub fn clear(&self) -> Result<(), CacheError> {
        self.conn.execute_batch(
            "BEGIN IMMEDIATE;
             DELETE FROM playlists;
             DELETE FROM tracks;
             DELETE FROM lyrics;
             COMMIT;
             PRAGMA wal_checkpoint(TRUNCATE);",
        )?;
        Ok(())
    }

    fn replace_tracks(
        &self,
        playlist_id: Option<&str>,
        tracks: &[Track],
    ) -> Result<(), CacheError> {
        let tx = self.conn.unchecked_transaction()?;
        match playlist_id {
            Some(id) => tx.execute("DELETE FROM tracks WHERE playlist_id = ?1", params![id])?,
            None => tx.execute("DELETE FROM tracks WHERE playlist_id IS NULL", [])?,
        };
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO tracks
                 (video_id, set_video_id, title, artists, album, duration,
                  thumbnail_url, is_explicit, playlist_id, sort)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )?;
            for (i, t) in tracks.iter().enumerate() {
                let artists = join_artists(&t.artists);
                stmt.execute(params![
                    t.video_id.as_str(),
                    t.set_video_id.as_ref().map(|s| s.as_str()),
                    t.title,
                    artists.as_ref(),
                    t.album,
                    t.duration.as_secs() as i64,
                    t.thumbnail_url,
                    t.is_explicit as i64,
                    playlist_id,
                    i as i64,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    fn select_tracks(&self, playlist_id: Option<&str>) -> Result<Vec<Track>, CacheError> {
        const BY_PLAYLIST: &str = "SELECT video_id, set_video_id, title, artists, album, duration,
                    thumbnail_url, is_explicit
             FROM tracks WHERE playlist_id = ?1 ORDER BY sort";
        const LIBRARY_SONGS: &str =
            "SELECT video_id, set_video_id, title, artists, album, duration,
                    thumbnail_url, is_explicit
             FROM tracks WHERE playlist_id IS NULL ORDER BY sort";
        let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<Track> {
            let artists = r.get_ref(3)?.as_str().unwrap_or("");
            Ok(Track {
                video_id: VideoId::from(r.get::<_, String>(0)?),
                set_video_id: r.get::<_, Option<String>>(1)?.map(SetVideoId::from),
                title: r.get(2)?,
                artists: split_artists(artists),
                album: r.get(4)?,
                duration: TrackDuration::from_secs(r.get::<_, i64>(5)?.max(0) as u64),
                thumbnail_url: r.get(6)?,
                is_explicit: r.get::<_, i64>(7)? != 0,
            })
        };
        let rows = match playlist_id {
            Some(id) => {
                let mut stmt = self.conn.prepare_cached(BY_PLAYLIST)?;
                let mapped = stmt.query_map(params![id], map_row)?;
                mapped.collect::<Result<Vec<_>, _>>()?
            }
            None => {
                let mut stmt = self.conn.prepare_cached(LIBRARY_SONGS)?;
                let mapped = stmt.query_map([], map_row)?;
                mapped.collect::<Result<Vec<_>, _>>()?
            }
        };
        Ok(rows)
    }
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn join_artists(artists: &[String]) -> Cow<'_, str> {
    match artists {
        [] => Cow::Borrowed(""),
        [single] => Cow::Borrowed(single.as_str()),
        many => Cow::Owned(many.join(ARTIST_SEP_STR)),
    }
}

fn is_corrupt_error(err: &CacheError) -> bool {
    match err {
        CacheError::Sqlite(rusqlite::Error::SqliteFailure(ffi, _)) => matches!(
            ffi.code,
            ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase
        ),
        _ => false,
    }
}

fn remove_sqlite_files(path: &std::path::Path) {
    let _ = std::fs::remove_file(path);
    let mut wal = path.as_os_str().to_os_string();
    wal.push("-wal");
    let _ = std::fs::remove_file(std::path::PathBuf::from(wal));
    let mut shm = path.as_os_str().to_os_string();
    shm.push("-shm");
    let _ = std::fs::remove_file(std::path::PathBuf::from(shm));
}

fn privacy_to_str(p: Privacy) -> &'static str {
    match p {
        Privacy::Private => "private",
        Privacy::Public => "public",
        Privacy::Unlisted => "unlisted",
    }
}

/// Unknown values load as `Private` — a cache row is never worth failing over,
/// and private is the safe assumption about someone's playlist.
fn privacy_from_str(s: &str) -> Privacy {
    match s {
        "public" => Privacy::Public,
        "unlisted" => Privacy::Unlisted,
        _ => Privacy::Private,
    }
}

fn split_artists(joined: &str) -> Vec<String> {
    if joined.is_empty() {
        Vec::new()
    } else {
        joined.split(ARTIST_SEP).map(|s| s.to_owned()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_in_memory_and_starts_empty() {
        let c = Cache::open_in_memory().unwrap();
        assert!(c.load_playlists().unwrap().is_empty());
    }

    #[test]
    fn playlists_round_trip() {
        let c = Cache::open_in_memory().unwrap();
        c.save_playlists(&[
            Playlist {
                track_count: Some(12),
                ..Playlist::stub("p1", "Focus")
            },
            Playlist::stub("p2", "Chill"),
        ])
        .unwrap();
        let got = c.load_playlists().unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].title, "Focus");
        assert_eq!(got[0].track_count, Some(12));
    }

    #[test]
    fn saving_replaces_rather_than_appends() {
        // A refresh must not duplicate rows.
        let c = Cache::open_in_memory().unwrap();
        c.save_playlists(&[Playlist::stub("p1", "A")]).unwrap();
        c.save_playlists(&[Playlist::stub("p1", "A renamed")])
            .unwrap();
        let got = c.load_playlists().unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].title, "A renamed");
    }

    #[test]
    fn playlist_tracks_round_trip_preserving_order_and_set_video_id() {
        let c = Cache::open_in_memory().unwrap();
        let id = PlaylistId::from("p1");
        let tracks = vec![
            Track {
                set_video_id: Some(SetVideoId::from("s1")),
                ..Track::stub("v1", "First")
            },
            Track {
                set_video_id: Some(SetVideoId::from("s2")),
                ..Track::stub("v2", "Second")
            },
        ];
        c.save_playlist_tracks(&id, &tracks).unwrap();
        let got = c.load_playlist_tracks(&id).unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].title, "First", "order must survive the round trip");
        assert_eq!(
            got[1].set_video_id,
            Some(SetVideoId::from("s2")),
            "removal depends on this"
        );
    }

    #[test]
    fn tracks_for_an_unknown_playlist_are_empty_not_an_error() {
        let c = Cache::open_in_memory().unwrap();
        assert!(
            c.load_playlist_tracks(&PlaylistId::from("nope"))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn multiple_artists_survive_the_round_trip() {
        let c = Cache::open_in_memory().unwrap();
        let t = Track {
            artists: vec!["A".into(), "B".into()],
            ..Track::stub("v1", "T")
        };
        c.save_library_songs(&[t]).unwrap();
        assert_eq!(c.load_library_songs().unwrap()[0].artists, vec!["A", "B"]);
    }

    #[test]
    fn clear_empties_every_table() {
        let c = Cache::open_in_memory().unwrap();
        c.save_playlists(&[Playlist::stub("p1", "A")]).unwrap();
        c.save_library_songs(&[Track::stub("v1", "T")]).unwrap();
        c.clear().unwrap();
        assert!(c.load_playlists().unwrap().is_empty());
        assert!(c.load_library_songs().unwrap().is_empty());
    }

    #[test]
    fn a_playlist_leaving_the_library_takes_its_cached_tracks_with_it() {
        // save_playlists wipes and rewrites the playlists table, but tracks are
        // keyed per playlist id, so rows for a deleted playlist stayed forever.
        let c = Cache::open_in_memory().unwrap();
        let keep = PlaylistId::from("keep");
        let gone = PlaylistId::from("gone");
        c.save_playlists(&[
            Playlist::stub("keep", "Keep"),
            Playlist::stub("gone", "Gone"),
        ])
        .unwrap();
        c.save_playlist_tracks(&keep, &[Track::stub("a", "A")])
            .unwrap();
        c.save_playlist_tracks(&gone, &[Track::stub("b", "B")])
            .unwrap();
        assert_eq!(c.load_playlist_tracks(&gone).unwrap().len(), 1);

        // The next refresh no longer includes `gone`.
        c.save_playlists(&[Playlist::stub("keep", "Keep")]).unwrap();

        assert_eq!(
            c.load_playlist_tracks(&keep).unwrap().len(),
            1,
            "a surviving playlist keeps its tracks"
        );
        assert!(
            c.load_playlist_tracks(&gone).unwrap().is_empty(),
            "a departed playlist must not keep track rows forever"
        );
    }

    #[test]
    fn reaping_orphans_does_not_touch_the_library_songs() {
        let c = Cache::open_in_memory().unwrap();
        c.save_library_songs(&[Track::stub("lib", "Lib")]).unwrap();
        c.save_playlists(&[Playlist::stub("keep", "Keep")]).unwrap();
        assert_eq!(
            c.load_library_songs().unwrap().len(),
            1,
            "library songs have playlist_id IS NULL and must survive the reap"
        );
    }

    #[test]
    fn a_corrupt_database_file_is_rebuilt_rather_than_fatal() {
        // The cache is disposable; a bad file must never block startup.
        let dir = std::env::temp_dir().join(format!("ytmcache{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cache.db");
        std::fs::write(&path, b"this is not a database").unwrap();
        let c = Cache::open(&path).expect("must recover, not fail");
        assert!(c.load_playlists().unwrap().is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn downloaded_tracks_crud_operations() {
        let cache = Cache::open_in_memory().unwrap();
        let track = DownloadedTrack {
            video_id: VideoId::from("vid1"),
            title: "Song 1".into(),
            artists: vec!["Artist A".into()],
            album: Some("Album X".into()),
            duration_secs: 180,
            thumbnail_url: None,
            file_path: "/tmp/music/vid1.opus".into(),
            file_size_bytes: 4 * 1024 * 1024,
            downloaded_at: 1700000000,
        };

        assert!(!cache.is_track_downloaded(&track.video_id).unwrap());
        cache.save_downloaded_track(&track).unwrap();
        assert!(cache.is_track_downloaded(&track.video_id).unwrap());

        let list = cache.get_downloaded_tracks().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].title, "Song 1");

        cache.remove_downloaded_track(&track.video_id).unwrap();
        assert!(!cache.is_track_downloaded(&track.video_id).unwrap());
    }

    #[test]
    fn open_read_only_reads_concurrently_without_migrating() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ytmcache-ro-{}-{nanos}", std::process::id()));
        let path = dir.join("cache.db");
        let writer = Cache::open(&path).unwrap();
        writer
            .save_playlists(&[Playlist::stub("p1", "Chill")])
            .unwrap();

        let reader = Cache::open_read_only(&path).unwrap();
        let got = reader.load_playlists().unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].title, "Chill");

        drop(reader);
        drop(writer);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn busy_error_is_not_classified_as_corruption() {
        let busy = CacheError::Sqlite(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
            None,
        ));
        assert!(!is_corrupt_error(&busy));

        let corrupt = CacheError::Sqlite(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_NOTADB),
            None,
        ));
        assert!(is_corrupt_error(&corrupt));
    }

    #[test]
    fn lyrics_round_trip_preserves_timestamps_and_romanization() {
        let cache = Cache::open_in_memory().unwrap();
        let vid = VideoId::from("vid_lyr");
        assert!(cache.load_lyrics(&vid).unwrap().is_none());

        let original = Lyrics {
            lines: vec![
                LyricLine::from_parts(Some(5_000), "사랑해".into(), Some("saranghae".into())),
                LyricLine::from_parts(Some(10_500), "Hello".into(), None),
            ],
            synced: true,
            source: "LRCLIB".into(),
        };
        cache.save_lyrics(&vid, Some(&original)).unwrap();
        assert_eq!(cache.load_lyrics(&vid).unwrap(), Some(Some(original)));

        let miss_id = VideoId::from("vid_none");
        cache.save_lyrics(&miss_id, None).unwrap();
        assert_eq!(cache.load_lyrics(&miss_id).unwrap(), Some(None));
    }
}
