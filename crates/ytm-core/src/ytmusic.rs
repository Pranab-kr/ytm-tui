//! The live MusicSource. Wraps ytmapi-rs; the only file besides mapping.rs that
//! calls it.

use crate::{mapping, model::*, source::*};
use futures::StreamExt;
use std::collections::HashSet;
use std::time::{Duration, Instant};
use tokio::sync::RwLock;
use ytmapi_rs::YtMusic;
use ytmapi_rs::auth::noauth::NoAuthToken;
use ytmapi_rs::auth::{AuthToken, BrowserToken, LoggedIn};
use ytmapi_rs::builder::YtMusicBuilder;
use ytmapi_rs::common::{ApiOutcome, YoutubeID};
use ytmapi_rs::parse::SearchResultPlaylist;
use ytmapi_rs::query::playlist::PrivacyStatus;
use ytmapi_rs::query::search::{FilteredSearch, SearchQuery, SongsFilter};
use ytmapi_rs::query::{CreatePlaylistQuery, EditPlaylistQuery};

const FEED_CACHE_TTL: Duration = Duration::from_secs(60);
const MAX_LIBRARY_PAGES: usize = 10;
const ARTIST_PLAYLIST_PAGES: usize = 2;

/// Generic over the token type, though cookie auth is the only one left: the
/// generic is what keeps `MusicSource` free of any `ytmapi-rs` type, and it costs
/// nothing to keep.
pub struct YtMusicSource<A: AuthToken> {
    api: YtMusic<A>,
    feed_cache: RwLock<Option<(Instant, Vec<HomeShelf>)>>,
}

/// Build a shared `reqwest::Client` tuned for YouTube Music edge proxies
/// (raised HTTP/2 header limits, TCP keep-alive, and connection pooling).
pub fn build_reqwest_client() -> Result<reqwest::Client, SourceError> {
    reqwest::Client::builder()
        .use_rustls_tls()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .tcp_keepalive(Some(Duration::from_secs(60)))
        .pool_max_idle_per_host(8)
        .http2_max_header_list_size(512 * 1024)
        .build()
        .map_err(|e| SourceError::Network(e.to_string()))
}

impl YtMusicSource<NoAuthToken> {
    pub async fn unauthenticated() -> Result<Self, SourceError> {
        Self::unauthenticated_with_client(build_reqwest_client()?).await
    }

    pub async fn unauthenticated_with_client(
        reqwest_client: reqwest::Client,
    ) -> Result<Self, SourceError> {
        let client = ytmapi_rs::client::Client::new_from_reqwest_client(reqwest_client);
        let api = YtMusicBuilder::new_with_client(client)
            .build()
            .await
            .map_err(classify)?;
        Ok(Self {
            api,
            feed_cache: RwLock::new(None),
        })
    }
}

impl YtMusicSource<BrowserToken> {
    /// Cookie fallback (FR-A5).
    pub async fn from_cookie_file(path: impl AsRef<std::path::Path>) -> Result<Self, SourceError> {
        Self::from_cookie_file_with_client(path, build_reqwest_client()?).await
    }

    pub async fn from_cookie_file_with_client(
        path: impl AsRef<std::path::Path>,
        reqwest_client: reqwest::Client,
    ) -> Result<Self, SourceError> {
        let client = ytmapi_rs::client::Client::new_from_reqwest_client(reqwest_client);
        let api = YtMusicBuilder::new_with_client(client)
            .with_browser_token_cookie_file(path)
            .build()
            .await
            .map_err(classify)?;
        Ok(Self {
            api,
            feed_cache: RwLock::new(None),
        })
    }
}

/// Upstream errors are opaque strings; classify them into our variants so the
/// UI can show a sentence (NFR-9). Refine the substrings against real failures.
fn classify(e: ytmapi_rs::Error) -> SourceError {
    let kind = e.into_kind();
    if matches!(kind, ytmapi_rs::error::ErrorKind::ApiStatusFailed) {
        return SourceError::Other("YouTube rejected the request".to_owned());
    }
    let s = kind.to_string();
    classify_error_message(&s)
}

/// Variant of [`classify`] for `add_tracks`, where `STATUS_FAILED` specifically
/// indicates the track is already in the playlist.
fn classify_add_tracks(e: ytmapi_rs::Error) -> SourceError {
    let kind = e.into_kind();
    if matches!(kind, ytmapi_rs::error::ErrorKind::ApiStatusFailed) {
        return SourceError::AlreadyInPlaylist;
    }
    let s = kind.to_string();
    let lower = s.to_lowercase();
    if lower.contains("status_failed") {
        return SourceError::AlreadyInPlaylist;
    }
    classify_error_message_lower(&s, &lower)
}

fn classify_error_message(s: &str) -> SourceError {
    let lower = s.to_lowercase();
    classify_error_message_lower(s, &lower)
}

fn classify_error_message_lower(s: &str, l: &str) -> SourceError {
    if l.contains("401") || l.contains("unauthor") {
        SourceError::NotAuthenticated
    } else if l.contains("429")
        || l.contains("rate limit")
        || l.contains("ratelimit")
        || l.contains("too many requests")
        || l.contains("automated queries")
        || l.contains("we're sorry")
        || (l.contains("expected value") && (l.contains("line 1") || l.contains("line: 1")))
    {
        SourceError::RateLimited
    } else if l.contains("404") || l.contains("not found") {
        SourceError::NotFound(s.to_owned())
    } else if l.contains("parse") || l.contains("navigation") {
        SourceError::Parse(s.to_owned())
    } else if l.contains("status_failed") {
        SourceError::Other("YouTube rejected the request".to_owned())
    } else {
        SourceError::Network(s.to_owned())
    }
}

/// Run upstream's typed parse over a response we already hold, so we can inspect
/// the JSON first — upstream's parsers fail on an empty library section instead
/// of yielding an empty list. `parse_into` runs on JSON in hand: no extra request.
#[cfg(test)]
fn parse_json<Q, O>(query: &Q, json: String) -> Result<O, SourceError>
where
    O: ytmapi_rs::parse::ParseFrom<Q>,
{
    let val = parse_and_check_raw_value(&json)?;
    drop(json);
    parse_value(query, val, classify)
}

fn parse_value<Q, O>(
    query: &Q,
    val: serde_json::Value,
    map_err: fn(ytmapi_rs::Error) -> SourceError,
) -> Result<O, SourceError>
where
    O: ytmapi_rs::parse::ParseFrom<Q>,
{
    let json: ytmapi_rs::json::Json =
        serde_json::from_value(val).map_err(|e| SourceError::Parse(e.to_string()))?;
    ytmapi_rs::parse::ProcessedResult {
        query,
        source: String::new(),
        json,
    }
    .parse_into()
    .map_err(map_err)
}

fn looks_like_bot_check_page(trimmed: &str) -> bool {
    trimmed.starts_with('<')
        || trimmed.contains("automated queries")
        || trimmed.contains("We're sorry")
        || trimmed.contains("we're sorry")
}

fn parse_and_check_raw_value(json: &str) -> Result<serde_json::Value, SourceError> {
    let trimmed = json.trim_start();
    // Fast-path valid JSON so legitimate song/playlist titles mentioning
    // "We're sorry" never trigger false rate-limit errors, and avoid 3 full
    // substring scans over ~300 KB JSON documents on every API response.
    if !(trimmed.starts_with('{') || trimmed.starts_with('[')) && looks_like_bot_check_page(trimmed)
    {
        return Err(SourceError::RateLimited);
    }
    let value: serde_json::Value = match serde_json::from_str(trimmed) {
        Ok(v) => v,
        Err(e) => {
            if looks_like_bot_check_page(trimmed) {
                return Err(SourceError::RateLimited);
            }
            return Err(SourceError::Parse(e.to_string()));
        }
    };
    if let Some(error) = classify_raw_api_error_value(&value) {
        return Err(error);
    }
    Ok(value)
}

fn classify_raw_api_error_value(value: &serde_json::Value) -> Option<SourceError> {
    let error = value.get("error")?;
    let code = error.get("code").and_then(serde_json::Value::as_i64);
    let message = error
        .get("message")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("YouTube API error");
    Some(match code {
        Some(401) => SourceError::NotAuthenticated,
        Some(429) => SourceError::RateLimited,
        _ => SourceError::Other(format!("YouTube API error ({message})")),
    })
}

/// The one song-search path, shared by the authenticated and the guest source:
/// `ytmapi-rs` 0.3.3's typed `search_songs` reads a UGC `artist • 43K views •
/// 3:26` byline as an album and aborts the whole response (PROGRESS.md 2026-09-02).
async fn song_search_from_raw<A: AuthToken>(
    api: &YtMusic<A>,
    query: &str,
) -> Result<Vec<Track>, SourceError> {
    let q: SearchQuery<'_, FilteredSearch<SongsFilter>> = SearchQuery::from(query);
    let json = api
        .raw_json_query::<SearchQuery<'_, FilteredSearch<SongsFilter>>>(&q)
        .await
        .map_err(classify)?;
    let val = parse_and_check_raw_value(&json)?;
    Ok(crate::search_raw::tracks_from_value(&val))
}

/// Maximum number of continuation pages to fetch for long playlists (>100 tracks).
const MAX_PLAYLIST_PAGES: usize = 10;

/// Playlist continuation query (works for both authenticated and guest tokens).
#[derive(Debug, Clone)]
struct GetPlaylistContinuationQuery(String);

macro_rules! impl_parse_home_raw {
    ($($q:ty),+ $(,)?) => {
        $(
            impl ytmapi_rs::parse::ParseFrom<$q> for HomeRaw {
                fn parse_from(_: ytmapi_rs::parse::ProcessedResult<$q>) -> ytmapi_rs::Result<Self> {
                    Ok(HomeRaw)
                }
            }
        )+
    };
}

impl_parse_home_raw!(
    GetPlaylistContinuationQuery,
    GetWatchRadioQuery,
    GetHomeQuery,
    GetHomeContinuationQuery,
);

impl<A: AuthToken> ytmapi_rs::query::Query<A> for GetPlaylistContinuationQuery {
    type Output = HomeRaw;
    type Method = ytmapi_rs::query::PostMethod;
}

impl ytmapi_rs::query::PostQuery for GetPlaylistContinuationQuery {
    fn header(&self) -> serde_json::Map<String, serde_json::Value> {
        serde_json::Map::new()
    }
    fn params(&self) -> Vec<(&str, std::borrow::Cow<'_, str>)> {
        vec![
            ("continuation", std::borrow::Cow::from(self.0.as_str())),
            ("type", std::borrow::Cow::from("next")),
        ]
    }
    fn path(&self) -> &str {
        "browse"
    }
}

/// Retry once on transient network failures for idempotent raw JSON continuation fetches.
async fn raw_json_with_retry<A, Q>(api: &YtMusic<A>, query: &Q) -> Result<String, SourceError>
where
    A: AuthToken,
    Q: ytmapi_rs::query::Query<A> + ytmapi_rs::query::PostQuery,
{
    match api.raw_json_query::<Q>(query).await {
        Ok(json) => Ok(json),
        Err(first_err) => {
            let classified = classify(first_err);
            if matches!(classified, SourceError::Network(_)) {
                tokio::time::sleep(Duration::from_millis(300)).await;
                api.raw_json_query::<Q>(query).await.map_err(classify)
            } else {
                Err(classified)
            }
        }
    }
}

/// Shared playlist loader for authenticated and guest sources: parses page 1
/// once, attaches `setVideoId`s, and follows continuation pages so >100-track
/// playlists load completely.
async fn fetch_playlist_tracks<A: AuthToken>(
    api: &YtMusic<A>,
    id: PlaylistId,
    max_pages: usize,
) -> Result<Vec<Track>, SourceError> {
    let browse_id = id.browse_cow();
    let query = ytmapi_rs::query::GetPlaylistTracksQuery::new(
        ytmapi_rs::common::PlaylistID::from_raw(browse_id.as_ref()),
    );
    let json = api
        .raw_json_query::<ytmapi_rs::query::GetPlaylistTracksQuery>(&query)
        .await
        .map_err(classify)?;
    let val = parse_and_check_raw_value(&json)?;
    drop(json);
    let rows = crate::playlist_raw::entry_ids_from_value(&val);
    let mut token = crate::playlist_raw::continuation_token_from_value(&val);

    let items: Vec<ytmapi_rs::parse::PlaylistItem> = parse_value(&query, val, classify)?;
    let page1_tracks: Vec<Track> = items
        .into_iter()
        .filter_map(mapping::into_track_from_playlist_item)
        .collect();
    let mut tracks = crate::playlist_raw::attach_entry_ids(page1_tracks, &rows);

    for page in 1..max_pages {
        let Some(tok) = token.take() else { break };
        let cq = GetPlaylistContinuationQuery(tok);
        let page_json = match raw_json_with_retry(api, &cq).await {
            Ok(j) => j,
            Err(e) => {
                tracing::warn!(page, error = %e, "playlist continuation fetch stopped early");
                break;
            }
        };
        let page_val = match parse_and_check_raw_value(&page_json) {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(page, error = %e, "playlist continuation parse stopped early");
                break;
            }
        };
        let more = crate::playlist_raw::continuation_tracks_from_value(&page_val);
        if more.is_empty() {
            break;
        }
        tracks.extend(more);
        token = crate::playlist_raw::continuation_token_from_value(&page_val);
    }

    Ok(tracks)
}

/// YouTube Music "Up Next" radio query (`RDAMVM{video_id}`). Works for both
/// signed-in and guest sessions.
#[derive(Debug, Clone)]
struct GetWatchRadioQuery {
    video_id: String,
    playlist_id: String,
}

impl<A: AuthToken> ytmapi_rs::query::Query<A> for GetWatchRadioQuery {
    type Output = HomeRaw;
    type Method = ytmapi_rs::query::PostMethod;
}

impl ytmapi_rs::query::PostQuery for GetWatchRadioQuery {
    fn header(&self) -> serde_json::Map<String, serde_json::Value> {
        serde_json::Map::from_iter([
            ("videoId".to_string(), serde_json::json!(self.video_id)),
            (
                "playlistId".to_string(),
                serde_json::json!(self.playlist_id),
            ),
            ("isAudioOnly".to_string(), serde_json::json!(true)),
            (
                "enablePersistentPlaylistPanel".to_string(),
                serde_json::json!(true),
            ),
        ])
    }
    fn params(&self) -> Vec<(&str, std::borrow::Cow<'_, str>)> {
        vec![]
    }
    fn path(&self) -> &str {
        "next"
    }
}

async fn fetch_radio_tracks<A: AuthToken>(
    api: &YtMusic<A>,
    seed: VideoId,
) -> Result<Vec<Track>, SourceError> {
    let q = GetWatchRadioQuery {
        playlist_id: format!("RDAMVM{}", seed.as_str()),
        video_id: seed.0.clone(),
    };
    let json = api
        .raw_json_query::<GetWatchRadioQuery>(&q)
        .await
        .map_err(classify)?;
    let val = parse_and_check_raw_value(&json)?;
    Ok(radio_tracks_from_value(&val, &seed))
}

/// Extract "Up Next" radio tracks from a `/next` watch-playlist JSON payload,
/// omitting the seed video itself.
pub fn radio_tracks_from_value(v: &serde_json::Value, seed: &VideoId) -> Vec<Track> {
    const PANEL_PATH: &str = "/contents/singleColumnMusicWatchNextResultsRenderer/tabbedRenderer/watchNextTabbedResultsRenderer/tabs/0/tabRenderer/content/musicQueueRenderer/content/playlistPanelRenderer/contents";
    let Some(items) = v.pointer(PANEL_PATH).and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen: HashSet<&str> = HashSet::with_capacity(items.len() + 1);
    seen.insert(seed.as_str());

    for item in items {
        let Some(r) = item.get("playlistPanelVideoRenderer").or_else(|| {
            item.pointer(
                "/playlistPanelVideoWrapperRenderer/primaryRenderer/playlistPanelVideoRenderer",
            )
        }) else {
            continue;
        };
        let Some(vid) = r.get("videoId").and_then(serde_json::Value::as_str) else {
            continue;
        };
        if vid.is_empty() || !seen.insert(vid) {
            continue;
        }
        let title = r
            .pointer("/title/runs/0/text")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .trim();
        if title.is_empty() {
            continue;
        }

        let mut artists = Vec::new();
        let mut album = None;
        if let Some(runs) = r
            .pointer("/longBylineText/runs")
            .or_else(|| r.pointer("/shortBylineText/runs"))
            .and_then(serde_json::Value::as_array)
        {
            for run in runs {
                let text = run
                    .get("text")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .trim();
                if text.is_empty() || text == "•" || text == "," || text == "&" {
                    continue;
                }
                let page_type = run
                    .pointer("/navigationEndpoint/browseEndpoint/browseEndpointContextSupportedConfigs/browseEndpointContextMusicConfig/pageType")
                    .and_then(serde_json::Value::as_str);
                match page_type {
                    Some("MUSIC_PAGE_TYPE_ALBUM") => {
                        if album.is_none() {
                            album = Some(text.to_owned());
                        }
                    }
                    Some("MUSIC_PAGE_TYPE_ARTIST") | Some("MUSIC_PAGE_TYPE_USER_CHANNEL") => {
                        artists.push(text.to_owned());
                    }
                    _ => {
                        if artists.is_empty() && !text.chars().all(|c| c.is_ascii_digit()) {
                            artists.push(text.to_owned());
                        }
                    }
                }
            }
        }

        let duration = TrackDuration::from_secs(
            r.pointer("/lengthText/runs/0/text")
                .and_then(serde_json::Value::as_str)
                .map(mapping::parse_duration)
                .unwrap_or(0),
        );

        let thumbnail_url = r
            .pointer("/thumbnail/thumbnails")
            .and_then(serde_json::Value::as_array)
            .and_then(|arr| arr.last())
            .and_then(|t| t.get("url"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);

        let is_explicit = r
            .get("badges")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|badges| {
                badges.iter().any(|b| {
                    b.pointer("/musicInlineBadgeRenderer/icon/iconType")
                        .and_then(serde_json::Value::as_str)
                        == Some("MUSIC_EXPLICIT_BADGE")
                })
            });

        out.push(Track {
            video_id: VideoId::from(vid),
            set_video_id: None,
            title: title.to_owned(),
            artists,
            album,
            duration,
            thumbnail_url,
            is_explicit,
        });
    }
    out
}

/// YouTube answers a mutation with an outcome rather than an HTTP error, so a
/// silent `Failure` would look like success to the UI.
fn check_outcome(o: ApiOutcome) -> Result<(), SourceError> {
    match o {
        ApiOutcome::Success => Ok(()),
        ApiOutcome::Failure => Err(SourceError::Other("YouTube rejected the change".to_owned())),
    }
}

fn to_privacy_status(p: Privacy) -> PrivacyStatus {
    match p {
        Privacy::Public => PrivacyStatus::Public,
        Privacy::Private => PrivacyStatus::Private,
        Privacy::Unlisted => PrivacyStatus::Unlisted,
    }
}

/// YouTube Music's home feed (FR-B6). `ytmapi-rs` 0.3.3 has no home query, but
/// `Query`/`PostQuery` are user-implementable, so `browseId: FEmusic_home` needs
/// no fork (verified live 2026-08-31). Raw output; `home_feed` does the parsing.
#[derive(Debug)]
pub struct HomeRaw;

/// The `FEmusic_home` browse query.
#[derive(Debug, Clone)]
pub struct GetHomeQuery;

impl<A: LoggedIn> ytmapi_rs::query::Query<A> for GetHomeQuery {
    type Output = HomeRaw;
    type Method = ytmapi_rs::query::PostMethod;
}

impl ytmapi_rs::query::PostQuery for GetHomeQuery {
    fn header(&self) -> serde_json::Map<String, serde_json::Value> {
        serde_json::Map::from_iter([("browseId".to_string(), serde_json::json!("FEmusic_home"))])
    }
    fn params(&self) -> Vec<(&str, std::borrow::Cow<'_, str>)> {
        vec![]
    }
    fn path(&self) -> &str {
        "browse"
    }
}

/// The next page of the home feed — the useful one. Measured live: page 1 is
/// "Listen again" / "From your library" / "Listen together", while page 2 holds
/// "Quick picks", "Covers and remixes", "Heard in Shorts" — what the web leads with.
#[derive(Debug, Clone)]
pub struct GetHomeContinuationQuery(pub String);

impl<A: LoggedIn> ytmapi_rs::query::Query<A> for GetHomeContinuationQuery {
    type Output = HomeRaw;
    type Method = ytmapi_rs::query::PostMethod;
}

impl ytmapi_rs::query::PostQuery for GetHomeContinuationQuery {
    fn header(&self) -> serde_json::Map<String, serde_json::Value> {
        serde_json::Map::from_iter([("browseId".to_string(), serde_json::json!("FEmusic_home"))])
    }
    fn params(&self) -> Vec<(&str, std::borrow::Cow<'_, str>)> {
        vec![
            ("continuation", std::borrow::Cow::from(self.0.as_str())),
            ("type", std::borrow::Cow::from("next")),
        ]
    }
    fn path(&self) -> &str {
        "browse"
    }
}

/// How many home-feed pages to walk. Page 1 carries none of the shelves the web
/// player leads with, and three pages is where the returns flatten — each page is
/// a round trip the user waits on. Measured live 2026-08-31.
const HOME_PAGES: usize = 3;

/// Artist pages and their full song lists are public for both token types.
async fn fetch_artist_tracks<A: AuthToken>(
    api: &YtMusic<A>,
    id: ArtistId,
) -> Result<Vec<Track>, SourceError> {
    let raw = api
        .get_artist(ytmapi_rs::common::ArtistChannelID::from_raw(id.as_str()))
        .await
        .map_err(classify)?;
    let Some(songs) = raw.top_releases.songs else {
        return Ok(Vec::new());
    };
    let preview_len = songs.results.len();
    let full = fetch_playlist_tracks(
        api,
        PlaylistId::from(songs.browse_id.get_raw()),
        ARTIST_PLAYLIST_PAGES,
    )
    .await;
    if let Ok(rows) = &full
        && rows.len() >= preview_len
        && !rows.is_empty()
    {
        return full;
    }
    let preview: Vec<Track> = songs
        .results
        .into_iter()
        .map(mapping::into_track_from_artist_song)
        .collect();
    Ok(better_artist_tracks(preview, full))
}

/// Shared public query helpers across `BrowserToken` and `NoAuthToken`.
async fn fetch_album_tracks<A: AuthToken>(
    api: &YtMusic<A>,
    id: AlbumId,
) -> Result<Vec<Track>, SourceError> {
    let raw = api
        .get_album(ytmapi_rs::common::AlbumID::from_raw(id.as_str()))
        .await
        .map_err(classify)?;
    Ok(mapping::into_tracks_from_album(raw))
}

async fn fetch_playlist_details<A: AuthToken>(
    api: &YtMusic<A>,
    id: PlaylistId,
) -> Result<Playlist, SourceError> {
    let browse_id = id.browse_cow();
    let raw = api
        .get_playlist_details(ytmapi_rs::common::PlaylistID::from_raw(browse_id.as_ref()))
        .await
        .map_err(classify)?;
    Ok(mapping::into_playlist_from_details(raw))
}

async fn fetch_search_albums<A: AuthToken>(
    api: &YtMusic<A>,
    query: &str,
) -> Result<Vec<Album>, SourceError> {
    let raw = api.search_albums(query).await.map_err(classify)?;
    Ok(raw
        .into_iter()
        .map(mapping::into_album_from_search)
        .collect())
}

async fn fetch_search_artists<A: AuthToken>(
    api: &YtMusic<A>,
    query: &str,
) -> Result<Vec<Artist>, SourceError> {
    let raw = api.search_artists(query).await.map_err(classify)?;
    Ok(raw
        .into_iter()
        .map(mapping::into_artist_from_search)
        .collect())
}

async fn fetch_search_playlists<A: AuthToken>(
    api: &YtMusic<A>,
    query: &str,
) -> Result<Vec<Playlist>, SourceError> {
    let raw = api.search_playlists(query).await.map_err(classify)?;
    Ok(raw
        .into_iter()
        .filter_map(|p| match p {
            SearchResultPlaylist::Featured(f) => {
                Some(mapping::into_playlist_from_search_featured(f))
            }
            SearchResultPlaylist::Community(c) => {
                Some(mapping::into_playlist_from_search_community(c))
            }
            _ => None,
        })
        .collect())
}

async fn fetch_track_lyrics<A: AuthToken>(
    api: &YtMusic<A>,
    video_id: VideoId,
) -> Result<Option<crate::lyrics::Lyrics>, SourceError> {
    let lyrics_id = match api
        .get_lyrics_id(ytmapi_rs::common::VideoID::from_raw(video_id.as_str()))
        .await
    {
        Ok(id) => id,
        Err(_) => return Ok(None),
    };
    let raw = match api.get_lyrics(lyrics_id).await {
        Ok(l) => l,
        Err(_) => return Ok(None),
    };
    let source = if raw.source.trim().is_empty() {
        "YouTube Music".to_owned()
    } else {
        raw.source
    };
    let text = raw.lyrics;
    let parsed = tokio::task::spawn_blocking(move || crate::lyrics::from_plain(&text, source))
        .await
        .unwrap_or(None);
    Ok(parsed)
}

/// Which song list to show for an artist: the full playlist, or the page preview.
/// The shelf is a ~5-row preview with no thumbnail and no duration; its
/// `browse_id` playlist has both, so it wins when it arrived with as many rows.
fn better_artist_tracks(preview: Vec<Track>, full: Result<Vec<Track>, SourceError>) -> Vec<Track> {
    match full {
        // `>=` rather than `>`: at equal length the playlist rows are still the
        // better ones, because they carry art and durations the shelf does not.
        Ok(rows) if rows.len() >= preview.len() && !rows.is_empty() => rows,
        Ok(_) => preview,
        Err(e) => {
            // Not a toast: the preview rows are on screen and playable, so this
            // is a degraded result, not a failure the user must act on.
            tracing::debug!(error = %e, "artist songs playlist unavailable; keeping the page preview");
            preview
        }
    }
}

impl YtMusicSource<BrowserToken> {
    /// Walk the home feed, following continuations (FR-B6). A first-page
    /// error propagates — YouTube is unreachable. A later page failing
    /// just stops the walk rather than losing the shelves in hand.
    async fn feed_shelves(&self, allow_cache: bool) -> Result<Vec<HomeShelf>, SourceError> {
        if allow_cache
            && let Some((at, cached)) = self.feed_cache.read().await.as_ref()
            && at.elapsed() < FEED_CACHE_TTL
        {
            return Ok(cached.clone());
        }
        let first = self
            .api
            .raw_json_query::<GetHomeQuery>(&GetHomeQuery)
            .await
            .map_err(classify)?;
        let first_val = parse_and_check_raw_value(&first)?;
        let (mut shelves, mut token) = crate::home_feed::parse_page(&first_val);

        for page in 1..HOME_PAGES {
            let Some(t) = token.take() else { break };
            let q = GetHomeContinuationQuery(t);
            let page_json = match raw_json_with_retry(&self.api, &q).await {
                Ok(p) => p,
                Err(e) => {
                    tracing::warn!(page, error = %e, "home feed continuation stopped early");
                    break;
                }
            };
            let Ok(page_val) = parse_and_check_raw_value(&page_json) else {
                break;
            };
            let (more, next_tok) = crate::home_feed::parse_page(&page_val);
            shelves.extend(more);
            token = next_tok;
        }
        *self.feed_cache.write().await = Some((Instant::now(), shelves.clone()));
        Ok(shelves)
    }
}

impl MusicSource for YtMusicSource<BrowserToken> {
    fn library_playlists(&self) -> BoxFut<'_, Vec<Playlist>> {
        Box::pin(async move {
            let query = ytmapi_rs::query::GetLibraryPlaylistsQuery;
            let mut stream = std::pin::pin!(self.api.stream(&query));
            let mut out = Vec::new();
            for page in 0..MAX_LIBRARY_PAGES {
                let Some(next) = stream.next().await else {
                    break;
                };
                match next {
                    Ok(batch) => {
                        out.extend(batch.into_iter().map(mapping::into_playlist_from_library))
                    }
                    Err(e) if page == 0 => return Err(classify(e)),
                    Err(e) => {
                        tracing::warn!(page, error = %e, "library playlists pagination stopped early");
                        break;
                    }
                }
            }
            Ok(out)
        })
    }

    fn library_songs(&self) -> BoxFut<'_, Vec<Track>> {
        Box::pin(async move {
            let query = ytmapi_rs::query::GetLibrarySongsQuery::default();
            let mut stream = std::pin::pin!(self.api.stream(&query));
            let mut out = Vec::new();
            for page in 0..MAX_LIBRARY_PAGES {
                let Some(next) = stream.next().await else {
                    break;
                };
                match next {
                    Ok(batch) => {
                        out.extend(batch.into_iter().map(mapping::into_track_from_table_list))
                    }
                    Err(e) if page == 0 => return Err(classify(e)),
                    Err(e) => {
                        tracing::warn!(page, error = %e, "library songs pagination stopped early");
                        break;
                    }
                }
            }
            Ok(out)
        })
    }

    fn library_albums(&self) -> BoxFut<'_, Vec<Album>> {
        Box::pin(async move {
            // Raw JSON, not `get_library_albums`: with no saved albums
            // YouTube sends a `messageRenderer` where the parser demands
            // a `gridRenderer`, and that reached the user as a toast (FR-B3).
            let query = ytmapi_rs::query::GetLibraryAlbumsQuery::default();
            let json = self
                .api
                .raw_json_query::<ytmapi_rs::query::GetLibraryAlbumsQuery>(&query)
                .await
                .map_err(classify)?;
            let val = parse_and_check_raw_value(&json)?;
            drop(json);
            if crate::library_raw::is_empty_library_value(&val) {
                return Ok(Vec::new());
            }
            let raw: Vec<ytmapi_rs::parse::SearchResultAlbum> = parse_value(&query, val, classify)?;
            Ok(raw
                .into_iter()
                .map(mapping::into_album_from_search)
                .collect())
        })
    }

    fn library_artists(&self) -> BoxFut<'_, Vec<Artist>> {
        Box::pin(async move {
            // Same empty-library hazard as albums: an artist list that
            // empties would fail to parse rather than render empty.
            let query = ytmapi_rs::query::GetLibraryArtistsQuery::default();
            let json = self
                .api
                .raw_json_query::<ytmapi_rs::query::GetLibraryArtistsQuery>(&query)
                .await
                .map_err(classify)?;
            let val = parse_and_check_raw_value(&json)?;
            drop(json);
            if crate::library_raw::is_empty_library_value(&val) {
                return Ok(Vec::new());
            }
            let raw: Vec<ytmapi_rs::parse::LibraryArtist> = parse_value(&query, val, classify)?;
            Ok(raw
                .into_iter()
                .map(mapping::into_artist_from_library)
                .collect())
        })
    }

    fn home_shelves(&self) -> BoxFut<'_, Vec<HomeShelf>> {
        Box::pin(async move { self.feed_shelves(false).await })
    }

    fn recommended_albums(&self) -> BoxFut<'_, Vec<Album>> {
        Box::pin(async move {
            // Most accounts save no albums, so the library pane is a dead
            // end. The feed's album cards fill it instead.
            Ok(crate::home_feed::albums_from_shelves(
                &self.feed_shelves(true).await?,
            ))
        })
    }

    fn artist_tracks(&self, id: ArtistId) -> BoxFut<'_, Vec<Track>> {
        Box::pin(fetch_artist_tracks(&self.api, id))
    }

    fn album_tracks(&self, id: AlbumId) -> BoxFut<'_, Vec<Track>> {
        Box::pin(fetch_album_tracks(&self.api, id))
    }

    fn playlist_tracks(&self, id: PlaylistId) -> BoxFut<'_, Vec<Track>> {
        Box::pin(async move { fetch_playlist_tracks(&self.api, id, MAX_PLAYLIST_PAGES).await })
    }

    fn playlist_details(&self, id: PlaylistId) -> BoxFut<'_, Playlist> {
        Box::pin(fetch_playlist_details(&self.api, id))
    }

    fn search_songs(&self, query: String) -> BoxFut<'_, Vec<Track>> {
        Box::pin(async move { song_search_from_raw(&self.api, &query).await })
    }

    fn search_albums(&self, query: String) -> BoxFut<'_, Vec<Album>> {
        Box::pin(async move { fetch_search_albums(&self.api, &query).await })
    }

    fn search_artists(&self, query: String) -> BoxFut<'_, Vec<Artist>> {
        Box::pin(async move { fetch_search_artists(&self.api, &query).await })
    }

    fn search_playlists(&self, query: String) -> BoxFut<'_, Vec<Playlist>> {
        Box::pin(async move { fetch_search_playlists(&self.api, &query).await })
    }

    fn create_playlist(
        &self,
        title: String,
        description: Option<String>,
        privacy: Privacy,
    ) -> BoxFut<'_, PlaylistId> {
        Box::pin(async move {
            let query = CreatePlaylistQuery::new(
                title.as_str(),
                description.as_deref(),
                to_privacy_status(privacy),
            );
            let id = self.api.create_playlist(query).await.map_err(classify)?;
            Ok(PlaylistId(id.get_raw().to_owned()))
        })
    }

    fn edit_playlist(
        &self,
        id: PlaylistId,
        new_title: Option<String>,
        new_description: Option<String>,
        new_privacy: Option<Privacy>,
    ) -> BoxFut<'_, ()> {
        Box::pin(async move {
            if mapping::is_system_playlist(id.as_str()) {
                return Err(SourceError::NotEditable(id.0));
            }
            // Mutation endpoint: bare form. Batch title, description, and privacy
            // into a single `edit_playlist` request.
            let pid = ytmapi_rs::common::PlaylistID::from_raw(id.mutation_str());
            let query = if let Some(t) = new_title.as_deref() {
                let mut q = EditPlaylistQuery::new_title(pid, t);
                if let Some(d) = new_description.as_deref() {
                    q = q.with_new_description(d);
                }
                if let Some(p) = new_privacy {
                    q = q.with_new_privacy_status(to_privacy_status(p));
                }
                Some(q)
            } else if let Some(d) = new_description.as_deref() {
                let mut q = EditPlaylistQuery::new_description(pid, d);
                if let Some(p) = new_privacy {
                    q = q.with_new_privacy_status(to_privacy_status(p));
                }
                Some(q)
            } else {
                new_privacy
                    .map(|p| EditPlaylistQuery::new_privacy_status(pid, to_privacy_status(p)))
            };
            if let Some(q) = query {
                check_outcome(self.api.edit_playlist(q).await.map_err(classify)?)?;
            }
            Ok(())
        })
    }

    fn delete_playlist(&self, id: PlaylistId) -> BoxFut<'_, ()> {
        Box::pin(async move {
            if mapping::is_system_playlist(id.as_str()) {
                return Err(SourceError::NotEditable(id.0));
            }
            self.api
                .delete_playlist(ytmapi_rs::common::PlaylistID::from_raw(id.mutation_str()))
                .await
                .map_err(classify)
        })
    }

    fn add_tracks(&self, id: PlaylistId, videos: Vec<VideoId>) -> BoxFut<'_, ()> {
        Box::pin(async move {
            if mapping::is_system_playlist(id.as_str()) {
                return Err(SourceError::NotEditable(id.0));
            }
            let ids: Vec<_> = videos
                .iter()
                .map(|v| ytmapi_rs::common::VideoID::from_raw(v.as_str()))
                .collect();
            self.api
                .add_video_items_to_playlist(
                    ytmapi_rs::common::PlaylistID::from_raw(id.mutation_str()),
                    ids,
                )
                .await
                .map_err(classify_add_tracks)?;
            Ok(())
        })
    }

    /// Needs `SetVideoId`, not `VideoId` — see the doc comment on `SetVideoId`.
    fn remove_tracks(&self, id: PlaylistId, entries: Vec<SetVideoId>) -> BoxFut<'_, ()> {
        Box::pin(async move {
            // Refuse before the API call: a system playlist can never be edited.
            if mapping::is_system_playlist(id.as_str()) {
                return Err(SourceError::NotEditable(id.0));
            }
            let ids: Vec<_> = entries
                .iter()
                .map(|s| ytmapi_rs::common::SetVideoID::from_raw(s.as_str()))
                .collect();
            self.api
                .remove_playlist_items(
                    ytmapi_rs::common::PlaylistID::from_raw(id.mutation_str()),
                    ids,
                )
                .await
                .map_err(classify)
        })
    }

    fn radio_tracks(&self, video_id: VideoId) -> BoxFut<'_, Vec<Track>> {
        Box::pin(async move { fetch_radio_tracks(&self.api, video_id).await })
    }

    fn track_lyrics(&self, video_id: VideoId) -> BoxFut<'_, Option<crate::lyrics::Lyrics>> {
        Box::pin(fetch_track_lyrics(&self.api, video_id))
    }
}

/// Public browsing works with the visitor token; account methods deliberately
/// fail locally so callers get a clear error instead of probing private APIs.
impl MusicSource for YtMusicSource<NoAuthToken> {
    fn is_authenticated(&self) -> bool {
        false
    }

    fn library_playlists(&self) -> BoxFut<'_, Vec<Playlist>> {
        Box::pin(async { Err(SourceError::NotAuthenticated) })
    }
    fn library_songs(&self) -> BoxFut<'_, Vec<Track>> {
        Box::pin(async { Err(SourceError::NotAuthenticated) })
    }
    fn library_albums(&self) -> BoxFut<'_, Vec<Album>> {
        Box::pin(async { Err(SourceError::NotAuthenticated) })
    }
    fn library_artists(&self) -> BoxFut<'_, Vec<Artist>> {
        Box::pin(async { Err(SourceError::NotAuthenticated) })
    }
    fn home_shelves(&self) -> BoxFut<'_, Vec<HomeShelf>> {
        Box::pin(async { Err(SourceError::NotAuthenticated) })
    }
    fn recommended_albums(&self) -> BoxFut<'_, Vec<Album>> {
        Box::pin(async { Err(SourceError::NotAuthenticated) })
    }

    fn artist_tracks(&self, id: ArtistId) -> BoxFut<'_, Vec<Track>> {
        Box::pin(fetch_artist_tracks(&self.api, id))
    }

    fn album_tracks(&self, id: AlbumId) -> BoxFut<'_, Vec<Track>> {
        Box::pin(fetch_album_tracks(&self.api, id))
    }

    fn playlist_tracks(&self, id: PlaylistId) -> BoxFut<'_, Vec<Track>> {
        Box::pin(async move { fetch_playlist_tracks(&self.api, id, MAX_PLAYLIST_PAGES).await })
    }

    fn playlist_details(&self, id: PlaylistId) -> BoxFut<'_, Playlist> {
        Box::pin(fetch_playlist_details(&self.api, id))
    }

    fn search_songs(&self, query: String) -> BoxFut<'_, Vec<Track>> {
        Box::pin(async move { song_search_from_raw(&self.api, &query).await })
    }
    fn search_albums(&self, query: String) -> BoxFut<'_, Vec<Album>> {
        Box::pin(async move { fetch_search_albums(&self.api, &query).await })
    }
    fn search_artists(&self, query: String) -> BoxFut<'_, Vec<Artist>> {
        Box::pin(async move { fetch_search_artists(&self.api, &query).await })
    }
    fn search_playlists(&self, query: String) -> BoxFut<'_, Vec<Playlist>> {
        Box::pin(async move { fetch_search_playlists(&self.api, &query).await })
    }

    fn create_playlist(&self, _: String, _: Option<String>, _: Privacy) -> BoxFut<'_, PlaylistId> {
        Box::pin(async { Err(SourceError::NotAuthenticated) })
    }
    fn edit_playlist(
        &self,
        _: PlaylistId,
        _: Option<String>,
        _: Option<String>,
        _: Option<Privacy>,
    ) -> BoxFut<'_, ()> {
        Box::pin(async { Err(SourceError::NotAuthenticated) })
    }
    fn delete_playlist(&self, _: PlaylistId) -> BoxFut<'_, ()> {
        Box::pin(async { Err(SourceError::NotAuthenticated) })
    }
    fn add_tracks(&self, _: PlaylistId, _: Vec<VideoId>) -> BoxFut<'_, ()> {
        Box::pin(async { Err(SourceError::NotAuthenticated) })
    }
    fn remove_tracks(&self, _: PlaylistId, _: Vec<SetVideoId>) -> BoxFut<'_, ()> {
        Box::pin(async { Err(SourceError::NotAuthenticated) })
    }

    fn radio_tracks(&self, video_id: VideoId) -> BoxFut<'_, Vec<Track>> {
        Box::pin(async move { fetch_radio_tracks(&self.api, video_id).await })
    }

    fn track_lyrics(&self, video_id: VideoId) -> BoxFut<'_, Option<crate::lyrics::Lyrics>> {
        Box::pin(fetch_track_lyrics(&self.api, video_id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_http_client_builds_successfully() {
        assert!(build_reqwest_client().is_ok());
    }

    fn tracks(n: usize, art: bool) -> Vec<Track> {
        (0..n)
            .map(|i| Track {
                thumbnail_url: art.then(|| "https://example/a.jpg".to_owned()),
                duration: TrackDuration::from_secs(if art { 180 } else { 0 }),
                ..Track::stub(&format!("v{i}"), "T")
            })
            .collect()
    }

    #[tokio::test]
    #[ignore = "constructs the real upstream guest visitor token"]
    async fn guest_source_reports_not_authenticated() {
        let source = YtMusicSource::unauthenticated().await.unwrap();
        assert!(!source.is_authenticated());
    }

    #[tokio::test]
    #[ignore = "constructs the real upstream guest visitor token"]
    async fn guest_account_methods_return_not_authenticated() {
        let source = YtMusicSource::unauthenticated().await.unwrap();
        for error in [
            source.library_playlists().await.unwrap_err(),
            source.library_songs().await.unwrap_err(),
            source.library_albums().await.unwrap_err(),
            source.library_artists().await.unwrap_err(),
            source.home_shelves().await.unwrap_err(),
            source.recommended_albums().await.unwrap_err(),
            source
                .create_playlist("x".into(), None, Privacy::Private)
                .await
                .unwrap_err(),
            source
                .edit_playlist(PlaylistId::from("PLx"), None, None, None)
                .await
                .unwrap_err(),
            source
                .delete_playlist(PlaylistId::from("PLx"))
                .await
                .unwrap_err(),
            source
                .add_tracks(PlaylistId::from("PLx"), vec![])
                .await
                .unwrap_err(),
            source
                .remove_tracks(PlaylistId::from("PLx"), vec![])
                .await
                .unwrap_err(),
        ] {
            assert!(matches!(error, SourceError::NotAuthenticated));
        }
    }

    #[tokio::test]
    #[ignore = "live public artist search and track lookup"]
    async fn guest_can_find_an_artist_and_open_their_tracks() {
        let source = YtMusicSource::unauthenticated().await.unwrap();
        let artists = source.search_artists("Daft Punk".into()).await.unwrap();
        let artist = artists.first().expect("artist search results");
        let tracks = source.artist_tracks(artist.id.clone()).await.unwrap();
        assert!(!tracks.is_empty(), "artist page returned no songs");
    }

    #[tokio::test]
    #[ignore = "live InnerTube guest-search gate; run by hand"]
    async fn guest_song_search_returns_tracks() {
        // Exercises the real guest path: search_songs now runs raw_json_query
        // through search_raw, not upstream's typed parser. "freak" is the query
        // whose UGC view-count rows used to abort the whole response.
        let source = YtMusicSource::unauthenticated()
            .await
            .expect("guest handshake succeeds");
        let tracks = source
            .search_songs("freak".into())
            .await
            .expect("guest search succeeds");
        assert!(!tracks.is_empty(), "guest search returned no tracks");
    }

    #[test]
    fn song_search_error_bodies_become_classified_source_errors() {
        let unauthorized =
            parse_and_check_raw_value("{\"error\":{\"code\":401,\"message\":\"expired\"}}")
                .unwrap_err();
        assert!(matches!(unauthorized, SourceError::NotAuthenticated));

        let rate_limited =
            parse_and_check_raw_value("{\"error\":{\"code\":429,\"message\":\"quota\"}}")
                .unwrap_err();
        assert!(matches!(rate_limited, SourceError::RateLimited));

        assert!(parse_and_check_raw_value("{\"contents\":{}}").is_ok());
        // Legitimate titles containing "We're sorry" must NOT trigger false RateLimited errors.
        assert!(parse_and_check_raw_value("{\"title\":\"We're sorry (Official Audio)\"}").is_ok());
    }

    #[test]
    fn html_bot_check_bodies_become_rate_limited() {
        let html = "<html><head><title>Sorry...</title></head><body><h1>We're sorry...</h1><p>... but your computer or network may be sending automated queries.</p></body></html>";
        assert!(matches!(
            parse_and_check_raw_value(html),
            Err(SourceError::RateLimited)
        ));

        let query = ytmapi_rs::query::GetLibraryAlbumsQuery::default();
        let err =
            parse_json::<_, Vec<ytmapi_rs::parse::SearchResultAlbum>>(&query, html.to_string())
                .unwrap_err();
        assert!(matches!(err, SourceError::RateLimited));
    }

    #[test]
    fn duplicate_add_playlist_status_failed_becomes_already_in_playlist() {
        let json = r#"{"status": "STATUS_FAILED"}"#;
        let query = ytmapi_rs::query::playlist::AddPlaylistItemsQuery::new_from_videos(
            ytmapi_rs::common::PlaylistID::from_raw("PLtest"),
            vec![ytmapi_rs::common::VideoID::from_raw("test_video")],
            ytmapi_rs::query::playlist::DuplicateHandlingMode::default(),
        );
        let val = parse_and_check_raw_value(json).unwrap();
        let err = parse_value::<_, Vec<ytmapi_rs::parse::AddPlaylistItem>>(
            &query,
            val,
            classify_add_tracks,
        )
        .unwrap_err();
        assert!(
            matches!(err, SourceError::AlreadyInPlaylist),
            "expected AlreadyInPlaylist, got {err:?}"
        );
        assert_eq!(err.to_string(), "already in playlist");

        // Generic endpoints must NOT misclassify STATUS_FAILED as AlreadyInPlaylist.
        let val2 = parse_and_check_raw_value(json).unwrap();
        let generic_err =
            parse_value::<_, Vec<ytmapi_rs::parse::AddPlaylistItem>>(&query, val2, classify)
                .unwrap_err();
        assert!(matches!(generic_err, SourceError::Other(_)));
    }

    #[test]
    fn error_classifier_does_not_false_positive_on_rate_substrings() {
        assert!(matches!(
            classify_error_message("failed to generate client token"),
            SourceError::Network(_)
        ));
        assert!(matches!(
            classify_error_message("HTTP 429 rate limit exceeded"),
            SourceError::RateLimited
        ));
    }

    #[test]
    fn radio_tracks_parser_extracts_up_next_and_skips_seed() {
        let payload = serde_json::json!({
            "contents": {
                "singleColumnMusicWatchNextResultsRenderer": {
                    "tabbedRenderer": {
                        "watchNextTabbedResultsRenderer": {
                            "tabs": [{
                                "tabRenderer": {
                                    "content": {
                                        "musicQueueRenderer": {
                                            "content": {
                                                "playlistPanelRenderer": {
                                                    "contents": [
                                                        {
                                                            "playlistPanelVideoRenderer": {
                                                                "videoId": "seed1",
                                                                "title": { "runs": [{ "text": "Seed Song" }] },
                                                                "lengthText": { "runs": [{ "text": "3:10" }] }
                                                            }
                                                        },
                                                        {
                                                            "playlistPanelVideoRenderer": {
                                                                "videoId": "next1",
                                                                "title": { "runs": [{ "text": "Radio Gem" }] },
                                                                "longBylineText": {
                                                                    "runs": [
                                                                        {
                                                                            "text": "Daft Punk",
                                                                            "navigationEndpoint": {
                                                                                "browseEndpoint": {
                                                                                    "browseEndpointContextSupportedConfigs": {
                                                                                        "browseEndpointContextMusicConfig": {
                                                                                            "pageType": "MUSIC_PAGE_TYPE_ARTIST"
                                                                                        }
                                                                                    }
                                                                                }
                                                                            }
                                                                        },
                                                                        { "text": " • " },
                                                                        {
                                                                            "text": "Discovery",
                                                                            "navigationEndpoint": {
                                                                                "browseEndpoint": {
                                                                                    "browseEndpointContextSupportedConfigs": {
                                                                                        "browseEndpointContextMusicConfig": {
                                                                                            "pageType": "MUSIC_PAGE_TYPE_ALBUM"
                                                                                        }
                                                                                    }
                                                                                }
                                                                            }
                                                                        }
                                                                    ]
                                                                },
                                                                "lengthText": { "runs": [{ "text": "4:05" }] },
                                                                "thumbnail": { "thumbnails": [{ "url": "https://img/next1.jpg" }] }
                                                            }
                                                        }
                                                    ]
                                                }
                                            }
                                        }
                                    }
                                }
                            }]
                        }
                    }
                }
            }
        });
        let tracks = radio_tracks_from_value(&payload, &VideoId::from("seed1"));
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].video_id.as_str(), "next1");
        assert_eq!(tracks[0].title, "Radio Gem");
        assert_eq!(tracks[0].artists, vec!["Daft Punk"]);
        assert_eq!(tracks[0].album.as_deref(), Some("Discovery"));
        assert_eq!(tracks[0].duration, TrackDuration::from_secs(245));
        assert_eq!(
            tracks[0].thumbnail_url.as_deref(),
            Some("https://img/next1.jpg")
        );
    }

    #[test]
    fn the_typed_parser_the_bug_was_in_aborts_where_our_raw_parser_recovers() {
        // The scrubbed fixture is exactly the shape upstream could not parse, so
        // its typed search must still reject it — if this stops failing, the
        // fixture no longer reproduces the 2026-09-02 bug. Ours keeps 3 songs.
        let json = include_str!("../tests/fixtures/search_songs_ugc.json");
        let query = SearchQuery::<FilteredSearch<SongsFilter>>::from("freak");
        let typed =
            parse_json::<_, Vec<ytmapi_rs::parse::SearchResultSong>>(&query, json.to_owned());
        assert!(
            typed.is_err(),
            "upstream mistakes the UGC view-count byline for an album and aborts the response"
        );
        assert_eq!(
            crate::search_raw::tracks_from_raw(json).len(),
            3,
            "our raw parser keeps the usable songs the typed parser erased"
        );
    }

    #[test]
    fn the_full_playlist_replaces_the_five_row_preview() {
        // The owner saw only five songs per artist, each with no art and 0:00 —
        // that shelf is the web UI's preview above "Show all".
        let got = better_artist_tracks(tracks(5, false), Ok(tracks(40, true)));
        assert_eq!(got.len(), 40, "the full list must win");
        assert!(
            got[0].thumbnail_url.is_some(),
            "playlist entries carry the album art the shelf lacks"
        );
        assert_ne!(
            got[0].duration,
            TrackDuration::from_secs(0),
            "and a real duration"
        );
    }

    #[test]
    fn a_failed_follow_up_keeps_the_preview() {
        // Five playable rows beat an error for rows already on screen.
        let got = better_artist_tracks(tracks(5, false), Err(SourceError::RateLimited));
        assert_eq!(got.len(), 5);
    }

    #[test]
    fn an_empty_follow_up_keeps_the_preview() {
        // A playlist that parsed to nothing must not blank a shelf that had rows.
        let got = better_artist_tracks(tracks(5, false), Ok(Vec::new()));
        assert_eq!(got.len(), 5);
    }

    #[test]
    fn a_shorter_follow_up_keeps_the_preview() {
        // Fewer rows than the preview means the follow-up lost something; the
        // longer list is the safer answer.
        let got = better_artist_tracks(tracks(5, false), Ok(tracks(2, true)));
        assert_eq!(got.len(), 5);
    }

    #[test]
    fn an_artist_with_no_shelf_stays_empty() {
        assert!(better_artist_tracks(Vec::new(), Ok(Vec::new())).is_empty());
    }
}
