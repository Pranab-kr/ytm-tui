//! The single source of truth. Owned by the event loop — no locks, no sharing.

use crate::event::{AppEvent, InputAction};
use crate::mutation::{Mutation, MutationLog};
use crate::widgets::{row, tracklist};
use std::collections::HashSet;

/// Rows one wheel notch moves. Three is the common terminal default.
const WHEEL_ROWS: usize = 3;
use ytm_core::*;
use ytm_player::player::{PlaybackState, PlayerEvent, RepeatMode};

pub const TOAST_TTL_MS: u64 = 4_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Pane {
    /// YouTube Music's recommendation shelves (FR-B6). The landing pane: a
    /// library of nine liked songs is a poor thing to open on.
    #[default]
    Home,
    Playlists,
    Songs,
    Albums,
    Artists,
    Search,
    Queue,
    Downloads,
}

/// Sidebar order, and therefore what the number keys 1-8 select. The sidebar
/// widget renders from `SOURCES`, which must stay in this order — there is a
/// test pinning the two together.
pub const PANE_ORDER: [Pane; 8] = [
    Pane::Home,
    Pane::Playlists,
    Pane::Songs,
    Pane::Albums,
    Pane::Artists,
    Pane::Search,
    Pane::Queue,
    Pane::Downloads,
];

impl Pane {
    pub fn requires_auth(self) -> bool {
        matches!(
            self,
            Self::Home | Self::Playlists | Self::Songs | Self::Albums
        )
    }
}

/// Home row; headings are displayed but skipped by selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HomeRow {
    Heading(String),
    Item(HomeItem),
}

/// Pixels to request for album art. Comfortably covers a 40-column panel at
/// 10px/cell while cutting decoded RAM and network bytes by ~55% vs 600px.
pub const ART_PX: u32 = 400;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Focus {
    #[default]
    Sidebar,
    Main,
    SearchInput,
    /// Typing into the live row filter (`/`). Kept apart from `SearchInput`
    /// because a filter never issues a request — it narrows what is already on
    /// screen — and because both fields can hold text at once.
    FilterInput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Error,
}

#[derive(Debug, Clone)]
pub struct Toast {
    pub kind: ToastKind,
    pub text: String,
    /// Millis since app start, so expiry is testable without a clock.
    pub born_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmAction {
    DeletePlaylist(PlaylistId),
    RemoveTracks {
        playlist: PlaylistId,
        entries: Vec<SetVideoId>,
    },
    /// `behaviour.confirm_on_quit`. Unlike the others this settles no server
    /// edit, so the loop handles it before `confirm_action` is reached.
    Quit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Modal {
    Confirm {
        text: String,
        action: ConfirmAction,
    },
    Prompt {
        title: String,
        value: String,
        action: PromptAction,
    },
    Help,
    /// Which playlist to add the pending tracks to (FR-C4).
    ///
    /// Stored here so a refresh cannot change choices mid-decision.
    PickPlaylist {
        targets: Vec<VideoId>,
        choices: Vec<(PlaylistId, String)>,
        selected: usize,
    },
    /// Live synced / plain lyrics overlay (`y`).
    Lyrics {
        video_id: VideoId,
        title: String,
        artist: String,
        loading: bool,
        lyrics: Option<ytm_core::lyrics::Lyrics>,
        error: Option<String>,
        scroll: usize,
        follow_sync: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptAction {
    CreatePlaylist,
    RenamePlaylist(PlaylistId),
}

/// Docked live-lyrics panel shown beneath the right-side album art (`y` toggles it).
#[derive(Debug, Clone)]
pub struct LyricsPanel {
    pub visible: bool,
    pub romanized: bool,
    pub video_id: Option<VideoId>,
    pub loading: bool,
    pub lyrics: Option<ytm_core::lyrics::Lyrics>,
    pub error: Option<String>,
    pub scroll: usize,
    /// Automatically track the active synced lyric line; disabled while manually
    /// wheel-scrolling and re-enabled on track change, `c`, or clicking a line.
    pub follow_sync: bool,
}

impl Default for LyricsPanel {
    fn default() -> Self {
        Self {
            visible: false,
            romanized: true,
            video_id: None,
            loading: false,
            lyrics: None,
            error: None,
            scroll: 0,
            follow_sync: true,
        }
    }
}

#[derive(Default)]
pub struct AppState {
    /// Signed page offset, wrapped to the number of help pages at render time.
    pub help_page: isize,
    pub pane: Pane,
    pub focus: Focus,
    pub selected: usize,
    pub sidebar_selected: usize,
    pub scroll_offset: usize,
    /// Rows the list area can show, set by the loop from the frame size.
    ///
    /// Zero until the first frame; `page_height` supplies a safe floor.
    pub viewport_rows: usize,

    pub playlists: Vec<Playlist>,
    pub tracks: Vec<Track>,
    pub downloaded_tracks: Vec<Track>,
    /// O(1) lookup set synced with `downloaded_tracks` for inline `↓` badges.
    pub downloaded_ids: HashSet<VideoId>,
    pub albums: Vec<Album>,
    pub artists: Vec<Artist>,
    pub open_playlist: Option<PlaylistId>,

    /// The home feed's shelves, flattened to rows with their headings (FR-B6).
    pub home_rows: Vec<HomeRow>,

    /// Open artist id and heading; searched artists may not exist in `artists`.
    pub open_artist: Option<(ArtistId, String)>,
    /// The open artist's tracks. Kept apart from `tracks` so opening an artist
    /// cannot clobber the library songs or an open playlist's rows — the class
    /// of bug that made `selected_track` report rows that were not on screen.
    pub artist_tracks: Vec<Track>,

    /// Open album id and heading, with its tracks kept apart for the same
    /// reason as the artist's: an open album must not clobber anything else.
    pub open_album: Option<(AlbumId, String)>,
    pub album_tracks: Vec<Track>,

    /// Live substring filter over the rows on screen (`/`), independent of the
    /// Search pane's server-side query. Empty means no filter.
    pub filter: String,
    /// Optional byte offset of the caret inside `filter` (`None` means end of line).
    pub filter_cursor: Option<usize>,
    /// Optional byte offset of the caret inside `Modal::Prompt::value` (`None` = end).
    pub prompt_cursor: Option<usize>,

    /// True while the Artists pane's own search field is showing results.
    ///
    /// Distinguishes online artist results from the followed-artist list.
    pub artist_search_active: bool,
    /// Artist search borrows the input field without losing the song query.
    pub saved_song_query: String,

    pub search_query: String,
    /// Byte offset of the caret within `search_query`. Bytes, not chars, so it
    /// can index the string directly — always kept on a char boundary.
    pub search_cursor: usize,
    pub search_results: Vec<Track>,

    /// Multi-select for bulk add/remove (FR-C4).
    pub marked: HashSet<VideoId>,

    /// Anchor row of an active range selection, or `None` outside visual mode.
    pub visual_anchor: Option<usize>,
    /// Marks that existed when visual mode began, so recomputing the range
    /// cannot discard rows the user had already marked by hand.
    pub marks_before_visual: HashSet<VideoId>,

    pub now_playing: Option<Track>,
    pub playback: PlaybackState,
    pub position: TrackDuration,
    /// Sub-second playback position in milliseconds for tight synced-lyrics highlighting.
    pub position_ms: u64,
    pub duration: TrackDuration,
    pub lyrics: LyricsPanel,
    pub volume: u8,
    pub muted: bool,
    pub shuffle: bool,
    pub repeat: RepeatMode,
    pub queue: Vec<Track>,
    pub queue_current: Option<usize>,

    /// Edits applied locally that the server has not confirmed yet (FR-C6).
    pub pending: MutationLog,
    pub loading: bool,
    /// Active background fetch count so overlapping loads do not extinguish
    /// the spinner early and skipped loads never leave it stuck.
    pub in_flight_loads: usize,
    pub guest: bool,
    /// True when the source handshake failed for want of a connection. The UI
    /// still works from cache and downloads; network actions are refused with
    /// an offline notice instead of a raw transport error.
    pub offline: bool,
    pub toasts: Vec<Toast>,
    pub modal: Option<Modal>,
    pub should_quit: bool,
    pub elapsed_ms: u64,
}

impl AppState {
    pub fn begin_load(&mut self) {
        self.in_flight_loads = self.in_flight_loads.saturating_add(1);
        self.loading = true;
    }

    pub fn end_load(&mut self) {
        self.in_flight_loads = self.in_flight_loads.saturating_sub(1);
        if self.in_flight_loads == 0 {
            self.loading = false;
        }
    }

    pub fn clear_loads(&mut self) {
        self.in_flight_loads = 0;
        self.loading = false;
    }

    /// Best-available playback position in milliseconds for synced lyrics.
    pub fn effective_position_ms(&self) -> u64 {
        if self.position_ms > 0 {
            self.position_ms
        } else {
            self.position.as_secs().saturating_mul(1000)
        }
    }

    /// Currently active synced lyric line index if lyrics are displayed.
    pub fn active_lyric_line(&self) -> Option<usize> {
        let pos_ms = self.effective_position_ms();
        if let Some(Modal::Lyrics {
            lyrics: Some(l), ..
        }) = &self.modal
        {
            return l.active_line_index(pos_ms);
        }
        if self.lyrics.visible
            && let Some(l) = &self.lyrics.lyrics
        {
            return l.active_line_index(pos_ms);
        }
        None
    }

    pub fn apply(&mut self, ev: AppEvent) {
        match ev {
            AppEvent::Input(a) => self.apply_input(a),
            AppEvent::Player(p) => self.apply_player(p),
            AppEvent::Tick => self.expire_toasts(self.elapsed_ms),
            AppEvent::Resize => {}

            AppEvent::PlaylistsLoaded(v) => {
                self.playlists = v;
                self.end_load();
            }
            AppEvent::LibrarySongsLoaded(v) => {
                // Never overwrite an open playlist's track list with a late library refresh.
                if self.open_playlist.is_none() {
                    self.tracks = v;
                }
                self.end_load();
            }
            AppEvent::DownloadedTracksLoaded(v) => {
                self.downloaded_ids = v.iter().map(|t| t.video_id.clone()).collect();
                self.downloaded_tracks = v;
                self.end_load();
            }
            AppEvent::DownloadedTrackSaved(track) => {
                let title = track.title.clone();
                if self.downloaded_ids.insert(track.video_id.clone())
                    && !self
                        .downloaded_tracks
                        .iter()
                        .any(|t| t.video_id == track.video_id)
                {
                    self.downloaded_tracks.insert(0, track);
                }
                self.push_toast(
                    ToastKind::Success,
                    &format!("Downloaded \"{title}\""),
                    self.elapsed_ms,
                );
            }
            AppEvent::AlbumsLoaded(v) => {
                self.albums = v;
                self.end_load();
            }
            AppEvent::ArtistsLoaded(v) => {
                if !self.guest && !self.artist_search_active {
                    self.artists = v;
                }
                self.end_load();
            }
            AppEvent::ArtistSearchResults { query, artists } => {
                self.end_load();
                // Ignore results for a query the user has already moved past —
                // the same rule the song search follows.
                if self.artist_search_active && query == self.search_query {
                    self.artists = artists;
                    self.selected = 0;
                    self.scroll_offset = 0;
                }
            }
            AppEvent::HomeLoaded(shelves) => {
                self.set_home_shelves(shelves);
                self.end_load();
            }
            AppEvent::ArtistTracksLoaded { id, name, tracks } => {
                if self.pane == Pane::Artists {
                    self.focus = Focus::Main;
                }
                self.open_artist = Some((id, name));
                self.artist_tracks = tracks;
                self.selected = 0;
                self.scroll_offset = 0;
                self.end_load();
            }
            AppEvent::AlbumTracksLoaded { id, name, tracks } => {
                self.open_album = Some((id, name));
                self.album_tracks = tracks;
                self.selected = 0;
                self.scroll_offset = 0;
                self.end_load();
            }
            AppEvent::PlaylistTracksLoaded { id, tracks } => {
                self.open_playlist = Some(id);
                self.tracks = tracks;
                self.selected = 0;
                self.scroll_offset = 0;
                self.end_load();
            }
            AppEvent::SearchResults { query, tracks } => {
                // Even a superseded query completes one outstanding request.
                self.end_load();
                let current = if self.artist_search_active {
                    &self.saved_song_query
                } else {
                    &self.search_query
                };
                if &query == current {
                    self.search_results = tracks;
                    if self.pane == Pane::Search {
                        self.selected = 0;
                        self.scroll_offset = 0;
                    }
                }
            }

            // Art (now-playing and row covers) is owned by the loop's `ArtCache`,
            // not by state — protocol objects are not comparable, cloneable, or
            // meaningful to a test backend. State ignores them so `apply` stays a
            // pure reducer.
            AppEvent::ArtLoaded { .. }
            | AppEvent::ArtFailed { .. }
            | AppEvent::RowArtLoaded { .. }
            | AppEvent::RowArtFailed { .. } => {}

            AppEvent::LyricsLoaded { video_id, lyrics } => {
                if self.lyrics.video_id.as_ref() == Some(&video_id) {
                    self.lyrics.loading = false;
                    self.lyrics.lyrics = lyrics.clone();
                    self.lyrics.error = None;
                    self.lyrics.scroll = 0;
                    self.lyrics.follow_sync = true;
                }
                if let Some(Modal::Lyrics {
                    video_id: cur_id,
                    loading,
                    lyrics: slot,
                    error,
                    scroll,
                    follow_sync,
                    ..
                }) = self.modal.as_mut()
                    && *cur_id == video_id
                {
                    *loading = false;
                    *slot = lyrics;
                    *error = None;
                    *scroll = 0;
                    *follow_sync = true;
                }
            }
            AppEvent::LyricsFailed { video_id, message } => {
                if self.lyrics.video_id.as_ref() == Some(&video_id) {
                    self.lyrics.loading = false;
                    self.lyrics.error = Some(message.clone());
                }
                if let Some(Modal::Lyrics {
                    video_id: cur_id,
                    loading,
                    error,
                    ..
                }) = self.modal.as_mut()
                    && *cur_id == video_id
                {
                    *loading = false;
                    *error = Some(message);
                }
            }

            // Enqueueing is dispatched to the player and toasted by the event loop.
            AppEvent::EnqueueTracks { .. } => {}

            AppEvent::MutationOk {
                token,
                real_id,
                message,
            } => {
                self.commit(token, real_id);
                self.push_toast(ToastKind::Success, &message, self.elapsed_ms);
            }
            AppEvent::MutationFailed { token, message } => {
                self.rollback(token);
                self.push_toast(ToastKind::Error, &message, self.elapsed_ms);
            }

            AppEvent::DownloadFailed(m) => self.push_toast(ToastKind::Error, &m, self.elapsed_ms),
            AppEvent::Error(m) => {
                self.end_load();
                self.push_toast(ToastKind::Error, &m, self.elapsed_ms);
            }
        }
    }

    /// Synchronize `downloaded_ids` after bulk edits to `downloaded_tracks`.
    pub fn sync_downloaded_ids(&mut self) {
        self.downloaded_ids = self
            .downloaded_tracks
            .iter()
            .map(|t| t.video_id.clone())
            .collect();
    }

    fn apply_input(&mut self, a: InputAction) {
        if a == InputAction::ToggleRomanization
            && matches!(self.modal, None | Some(Modal::Lyrics { .. }))
        {
            self.lyrics.romanized = !self.lyrics.romanized;
            let label = if self.lyrics.romanized {
                "Romanized lyrics"
            } else {
                "Original lyrics"
            };
            self.push_toast(ToastKind::Info, label, self.elapsed_ms);
            return;
        }
        // A modal owns the keyboard while it is open. Note `Quit` is absent:
        // inside a prompt the keymap resolves `q` to `Char('q')`, and a confirm
        // must be answered or cancelled rather than quit out of.
        if let Some(modal) = self.modal.as_mut() {
            let prompt_cursor = &mut self.prompt_cursor;
            match (modal, a) {
                (_, InputAction::Cancel) => {
                    *prompt_cursor = None;
                    self.modal = None;
                }
                (Modal::Help, InputAction::OpenHelp) => self.modal = None,
                (
                    Modal::Help,
                    InputAction::NextPane
                    | InputAction::Right
                    | InputAction::Down
                    | InputAction::PageDown
                    | InputAction::ScrollDown,
                ) => self.help_page += 1,
                (
                    Modal::Help,
                    InputAction::PrevPane
                    | InputAction::Left
                    | InputAction::Up
                    | InputAction::PageUp
                    | InputAction::ScrollUp,
                ) => self.help_page -= 1,
                (Modal::Help, InputAction::Home) => self.help_page = 0,
                (Modal::Help, InputAction::End) => self.help_page = -1,
                (Modal::Prompt { value, .. }, InputAction::Char(c)) => {
                    let at = clamp_opt_cursor(value, *prompt_cursor);
                    value.insert(at, c);
                    let next = at + c.len_utf8();
                    *prompt_cursor = (next < value.len()).then_some(next);
                }
                (Modal::Prompt { value, .. }, InputAction::Backspace) => {
                    let at = clamp_opt_cursor(value, *prompt_cursor);
                    if let Some((i, _)) = value[..at].char_indices().next_back() {
                        value.remove(i);
                        *prompt_cursor = (i < value.len()).then_some(i);
                    }
                }
                (Modal::Prompt { value, .. }, InputAction::DeleteCharForward) => {
                    let at = clamp_opt_cursor(value, *prompt_cursor);
                    if at < value.len() {
                        value.remove(at);
                        *prompt_cursor = (at < value.len()).then_some(at);
                    }
                }
                (Modal::Prompt { value, .. }, InputAction::DeleteWordBack) => {
                    let at = clamp_opt_cursor(value, *prompt_cursor);
                    let from = crate::util::text::prev_word_boundary(value, at);
                    value.replace_range(from..at, "");
                    *prompt_cursor = (from < value.len()).then_some(from);
                }
                (Modal::Prompt { value, .. }, InputAction::CharLeft) => {
                    let at = clamp_opt_cursor(value, *prompt_cursor);
                    let next = value[..at]
                        .char_indices()
                        .next_back()
                        .map(|(i, _)| i)
                        .unwrap_or(0);
                    *prompt_cursor = Some(next);
                }
                (Modal::Prompt { value, .. }, InputAction::CharRight) => {
                    let at = clamp_opt_cursor(value, *prompt_cursor);
                    let next = value[at..]
                        .chars()
                        .next()
                        .map(|c| at + c.len_utf8())
                        .unwrap_or(at);
                    *prompt_cursor = (next < value.len()).then_some(next);
                }
                (Modal::Prompt { value, .. }, InputAction::WordLeft) => {
                    let at = clamp_opt_cursor(value, *prompt_cursor);
                    *prompt_cursor = Some(crate::util::text::prev_word_boundary(value, at));
                }
                (Modal::Prompt { value, .. }, InputAction::WordRight) => {
                    let at = clamp_opt_cursor(value, *prompt_cursor);
                    let next = crate::util::text::next_word_boundary(value, at);
                    *prompt_cursor = (next < value.len()).then_some(next);
                }
                (Modal::Prompt { .. }, InputAction::LineStart) => {
                    *prompt_cursor = Some(0);
                }
                (Modal::Prompt { .. }, InputAction::LineEnd) => {
                    *prompt_cursor = None;
                }
                (
                    Modal::PickPlaylist {
                        selected, choices, ..
                    },
                    InputAction::Down | InputAction::ScrollDown,
                ) => *selected = (*selected + 1).min(choices.len().saturating_sub(1)),
                (Modal::PickPlaylist { selected, .. }, InputAction::Up | InputAction::ScrollUp) => {
                    *selected = selected.saturating_sub(1)
                }
                (Modal::PickPlaylist { selected, .. }, InputAction::Home) => {
                    *selected = 0;
                }
                (
                    Modal::PickPlaylist {
                        selected, choices, ..
                    },
                    InputAction::End,
                ) => *selected = choices.len().saturating_sub(1),
                (
                    Modal::PickPlaylist {
                        selected, choices, ..
                    },
                    InputAction::PageDown,
                ) => {
                    *selected = (*selected + 5).min(choices.len().saturating_sub(1));
                }
                (Modal::PickPlaylist { selected, .. }, InputAction::PageUp) => {
                    *selected = selected.saturating_sub(5);
                }
                (Modal::Lyrics { .. }, InputAction::OpenLyrics) => self.modal = None,
                (
                    Modal::Lyrics {
                        scroll,
                        follow_sync,
                        lyrics,
                        ..
                    },
                    InputAction::Down | InputAction::ScrollDown,
                ) => {
                    *follow_sync = false;
                    let max =
                        crate::widgets::lyrics::last_modal_max_scroll().unwrap_or_else(|| {
                            lyrics
                                .as_ref()
                                .map(|l| l.lines.len().saturating_sub(1))
                                .unwrap_or(0)
                        });
                    *scroll = scroll.saturating_add(1).min(max);
                }
                (
                    Modal::Lyrics {
                        scroll,
                        follow_sync,
                        ..
                    },
                    InputAction::Up | InputAction::ScrollUp,
                ) => {
                    *follow_sync = false;
                    *scroll = scroll.saturating_sub(1);
                }
                (
                    Modal::Lyrics {
                        scroll,
                        follow_sync,
                        lyrics,
                        ..
                    },
                    InputAction::PageDown,
                ) => {
                    *follow_sync = false;
                    let max =
                        crate::widgets::lyrics::last_modal_max_scroll().unwrap_or_else(|| {
                            lyrics
                                .as_ref()
                                .map(|l| l.lines.len().saturating_sub(1))
                                .unwrap_or(0)
                        });
                    *scroll = scroll.saturating_add(8).min(max);
                }
                (
                    Modal::Lyrics {
                        scroll,
                        follow_sync,
                        ..
                    },
                    InputAction::PageUp,
                ) => {
                    *follow_sync = false;
                    *scroll = scroll.saturating_sub(8);
                }
                (
                    Modal::Lyrics {
                        scroll,
                        follow_sync,
                        ..
                    },
                    InputAction::Home,
                ) => {
                    *follow_sync = false;
                    *scroll = 0;
                }
                (
                    Modal::Lyrics {
                        scroll,
                        follow_sync,
                        lyrics,
                        ..
                    },
                    InputAction::End,
                ) => {
                    *follow_sync = false;
                    *scroll =
                        crate::widgets::lyrics::last_modal_max_scroll().unwrap_or_else(|| {
                            lyrics
                                .as_ref()
                                .map(|l| l.lines.len().saturating_sub(1))
                                .unwrap_or(0)
                        });
                }
                (Modal::Lyrics { follow_sync, .. }, InputAction::FocusCurrent) => {
                    *follow_sync = true;
                }
                // Submission is the loop's job: it owns the API calls.
                _ => {}
            }
            return;
        }
        // Filter edits are local and preserve the selected source row.
        if self.focus == Focus::FilterInput {
            match a {
                InputAction::Char(c) => {
                    let keep = self.unfiltered_index_of_selected();
                    let at = clamp_opt_cursor(&self.filter, self.filter_cursor);
                    self.filter.insert(at, c);
                    let next = at + c.len_utf8();
                    self.filter_cursor = (next < self.filter.len()).then_some(next);
                    self.selected = self.visible_index_of_unfiltered(keep).unwrap_or(0);
                    self.scroll_offset = 0;
                    return;
                }
                InputAction::Backspace => {
                    let keep = self.unfiltered_index_of_selected();
                    let at = clamp_opt_cursor(&self.filter, self.filter_cursor);
                    if let Some((i, _)) = self.filter[..at].char_indices().next_back() {
                        self.filter.remove(i);
                        self.filter_cursor = (i < self.filter.len()).then_some(i);
                    }
                    self.selected = self.visible_index_of_unfiltered(keep).unwrap_or(0);
                    self.scroll_offset = 0;
                    return;
                }
                InputAction::DeleteCharForward => {
                    let keep = self.unfiltered_index_of_selected();
                    let at = clamp_opt_cursor(&self.filter, self.filter_cursor);
                    if at < self.filter.len() {
                        self.filter.remove(at);
                        self.filter_cursor = (at < self.filter.len()).then_some(at);
                    }
                    self.selected = self.visible_index_of_unfiltered(keep).unwrap_or(0);
                    self.scroll_offset = 0;
                    return;
                }
                InputAction::DeleteWordBack => {
                    let keep = self.unfiltered_index_of_selected();
                    let at = clamp_opt_cursor(&self.filter, self.filter_cursor);
                    let from = crate::util::text::prev_word_boundary(&self.filter, at);
                    self.filter.replace_range(from..at, "");
                    self.filter_cursor = (from < self.filter.len()).then_some(from);
                    self.selected = self.visible_index_of_unfiltered(keep).unwrap_or(0);
                    self.scroll_offset = 0;
                    return;
                }
                InputAction::CharLeft => {
                    let at = clamp_opt_cursor(&self.filter, self.filter_cursor);
                    let next = self.filter[..at]
                        .char_indices()
                        .next_back()
                        .map(|(i, _)| i)
                        .unwrap_or(0);
                    self.filter_cursor = Some(next);
                    return;
                }
                InputAction::CharRight => {
                    let at = clamp_opt_cursor(&self.filter, self.filter_cursor);
                    let next = self.filter[at..]
                        .chars()
                        .next()
                        .map(|c| at + c.len_utf8())
                        .unwrap_or(at);
                    self.filter_cursor = (next < self.filter.len()).then_some(next);
                    return;
                }
                InputAction::WordLeft => {
                    let at = clamp_opt_cursor(&self.filter, self.filter_cursor);
                    self.filter_cursor =
                        Some(crate::util::text::prev_word_boundary(&self.filter, at));
                    return;
                }
                InputAction::WordRight => {
                    let at = clamp_opt_cursor(&self.filter, self.filter_cursor);
                    let next = crate::util::text::next_word_boundary(&self.filter, at);
                    self.filter_cursor = (next < self.filter.len()).then_some(next);
                    return;
                }
                InputAction::LineStart => {
                    self.filter_cursor = Some(0);
                    return;
                }
                InputAction::LineEnd => {
                    self.filter_cursor = None;
                    return;
                }
                // First Esc/Enter leaves the field; a later Esc clears the filter.
                InputAction::Cancel | InputAction::Confirm => {
                    self.focus = Focus::Main;
                    return;
                }
                // Arrows & paging walk the filtered rows without leaving the field.
                InputAction::Down => {
                    self.select_next();
                    return;
                }
                InputAction::Up => {
                    self.select_prev();
                    return;
                }
                InputAction::PageDown | InputAction::PageUp => {
                    let step = self.page_step();
                    if a == InputAction::PageDown {
                        let n = self.list_len();
                        if n > 0 {
                            self.selected = (self.selected + step).min(n - 1);
                        }
                    } else {
                        self.selected = self.selected.saturating_sub(step);
                    }
                    return;
                }
                _ => return,
            }
        }

        if self.focus == Focus::SearchInput {
            match a {
                InputAction::Char(c) => {
                    let at = self.clamped_cursor();
                    self.search_query.insert(at, c);
                    self.search_cursor = at + c.len_utf8();
                    self.selected = 0;
                    return;
                }
                InputAction::Backspace => {
                    // Remove the char before the caret, by boundary rather than
                    // by byte: slicing mid-codepoint panics.
                    let at = self.clamped_cursor();
                    if let Some((i, _)) = self.search_query[..at].char_indices().next_back() {
                        self.search_query.remove(i);
                        self.search_cursor = i;
                    }
                    self.selected = 0;
                    return;
                }
                InputAction::DeleteCharForward => {
                    let at = self.clamped_cursor();
                    if at < self.search_query.len() {
                        self.search_query.remove(at);
                        self.selected = 0;
                    }
                    return;
                }
                // Ctrl+W. Shell-style, so it eats a trailing space with the word.
                InputAction::DeleteWordBack => {
                    let at = self.clamped_cursor();
                    let from = crate::util::text::prev_word_boundary(&self.search_query, at);
                    self.search_query.replace_range(from..at, "");
                    self.search_cursor = from;
                    self.selected = 0;
                    return;
                }
                InputAction::WordLeft => {
                    self.search_cursor = crate::util::text::prev_word_boundary(
                        &self.search_query,
                        self.clamped_cursor(),
                    );
                    return;
                }
                InputAction::WordRight => {
                    self.search_cursor = crate::util::text::next_word_boundary(
                        &self.search_query,
                        self.clamped_cursor(),
                    );
                    return;
                }
                InputAction::CharLeft => {
                    let at = self.clamped_cursor();
                    self.search_cursor = self.search_query[..at]
                        .char_indices()
                        .next_back()
                        .map(|(i, _)| i)
                        .unwrap_or(0);
                    return;
                }
                InputAction::CharRight => {
                    let at = self.clamped_cursor();
                    self.search_cursor = self.search_query[at..]
                        .chars()
                        .next()
                        .map(|c| at + c.len_utf8())
                        .unwrap_or(at);
                    return;
                }
                InputAction::LineStart => {
                    self.search_cursor = 0;
                    return;
                }
                InputAction::LineEnd => {
                    self.search_cursor = self.search_query.len();
                    return;
                }
                // Esc and Enter both leave the field for the results list.
                // Neither clears the query or the results — the user is going
                // to navigate what they just found.
                InputAction::Cancel | InputAction::Confirm => {
                    self.focus = Focus::Main;
                    return;
                }
                _ => {}
            }
        }
        match a {
            InputAction::Quit | InputAction::ForceQuit => self.should_quit = true,
            // Every row movement redraws an active range, so the four are
            // grouped rather than each remembering to call the refresh.
            InputAction::Down | InputAction::Up | InputAction::Home | InputAction::End => {
                match a {
                    InputAction::Down => self.select_next(),
                    InputAction::Up => self.select_prev(),
                    InputAction::Home => {
                        self.selected = 0;
                        self.skip_headings(true);
                    }
                    _ => {
                        self.selected = self.list_len().saturating_sub(1);
                        self.skip_headings(false);
                    }
                }
                self.refresh_visual_marks();
            }
            // Half-page (Ctrl+D / Ctrl+U) and full-page (PageDown / PageUp)
            // motion. Both resolved in the keymap from the beginning but were
            // never handled here, so every one of them silently did nothing.
            InputAction::PageDown | InputAction::PageUp => {
                let step = self.page_step();
                if a == InputAction::PageDown {
                    let n = self.list_len();
                    if n > 0 {
                        self.selected = (self.selected + step).min(n - 1);
                    }
                } else {
                    self.selected = self.selected.saturating_sub(step);
                }
                self.skip_headings(a == InputAction::PageDown);
                self.refresh_visual_marks();
            }
            // Wheel motion moves the viewport and only clamps an off-screen cursor.
            InputAction::ScrollDown | InputAction::ScrollUp => {
                self.scroll_by(a == InputAction::ScrollDown);
                self.refresh_visual_marks();
            }
            // `zz`, from vim: centre the selected row.
            InputAction::CenterOnCursor => self.center_on_cursor(),
            InputAction::FocusCurrent => self.focus_current(),
            // Tab / Shift+Tab cycle sources. These resolved in the keymap from
            // the very first version but no reducer ever handled them, so both
            // keys silently did nothing — the owner reported Tab as useless.
            InputAction::NextPane | InputAction::PrevPane => {
                let n = PANE_ORDER.len();
                let cur = PANE_ORDER.iter().position(|p| *p == self.pane).unwrap_or(0);
                for step in 1..=n {
                    let next = if a == InputAction::NextPane {
                        (cur + step) % n
                    } else {
                        (cur + n - (step % n)) % n
                    };
                    if !self.guest || !PANE_ORDER[next].requires_auth() {
                        // Reuse the number-key path so Tab and `1`-`7` cannot
                        // disagree about where a source lands you.
                        self.goto_source(next as u8 + 1);
                        break;
                    }
                }
            }
            InputAction::ToggleVisual => self.toggle_visual(),
            InputAction::OpenHelp => {
                self.help_page = 0;
                self.modal = Some(Modal::Help);
            }
            InputAction::OpenSearch => {
                // In the Artists pane, `S` searches *artists* and keeps the
                // results in that pane — the library list holds only the artists
                // you follow, so without this there is no way to reach any other.
                if self.pane == Pane::Artists {
                    self.begin_artist_search();
                    return;
                }
                self.set_pane(Pane::Search);
                self.focus = Focus::SearchInput;
                // Reopening lands the caret after whatever query is still there.
                self.search_cursor = self.search_query.len();
            }
            // `/` filters the rows already on screen, or re-focuses the search
            // box when already in the Search pane.
            InputAction::OpenFilter => {
                if self.pane == Pane::Search {
                    self.focus = Focus::SearchInput;
                    self.search_cursor = self.search_query.len();
                } else if self.pane != Pane::Home {
                    self.focus = Focus::FilterInput;
                    self.filter_cursor = None;
                }
            }
            InputAction::OpenQueue => self.set_pane(Pane::Queue),
            // Esc with a filter up clears it and restores the full list. Checked
            // before visual mode so the more visible state wins: a filtered list
            // is on screen and labelled, so Esc reads as "get rid of that".
            InputAction::Cancel if self.is_filtering() => {
                // Keep the cursor on the row the user was looking at. Resetting to
                // 0 meant Esc-then-Enter played the first track in the pane rather
                // than the one they had picked out of the filtered list.
                let keep = self.unfiltered_index_of_selected();
                self.filter.clear();
                self.filter_cursor = None;
                self.selected = keep;
                self.scroll_offset = 0;
            }
            // Esc means "undo this selection" while a range is being made.
            // Guarded so it only claims the key during visual mode; outside it,
            // Esc keeps whatever meaning it had.
            InputAction::Cancel if self.visual_anchor.is_some() => self.cancel_visual(),
            // Esc deselects marked tracks outside visual mode (e.g. tracks selected with 'v').
            InputAction::Cancel if !self.marked.is_empty() => self.clear_marks(),
            // `h` leaves a nested list before moving focus to the sidebar.
            InputAction::Left => {
                // An open playlist or an open artist is a level to leave. Without
                // the artist branch `h` focused the sidebar while the artist's
                // tracks stayed on screen, so there was no way back to the list.
                if self.close_open_playlist()
                    || self.close_open_artist()
                    || self.close_open_album()
                    || (!self.guest && self.close_artist_search())
                {
                    // Stay in the list: the user is navigating it, not leaving it.
                } else {
                    self.focus = Focus::Sidebar;
                }
            }
            // `l` descends where there is somewhere to go. On an artist row that
            // is their track list, which mirrors `l` on a playlist row.
            InputAction::Right => {
                if self.focus == Focus::Main && self.selected_artist().is_some() {
                    // The loop turns this into the fetch; state cannot call the
                    // API. Focus stays put so the rows replace the list in place.
                } else {
                    self.focus = Focus::Main;
                }
            }
            InputAction::GoTo(n) => self.goto_source(n),
            _ => {} // transport actions are handled by the loop, not here
        }
    }

    fn apply_player(&mut self, p: PlayerEvent) {
        match p {
            PlayerEvent::StateChanged(s) => self.playback = s,
            PlayerEvent::TrackChanged(t) => {
                self.duration = t.as_ref().map(|trk| trk.duration).unwrap_or_default();
                self.now_playing = t.clone();
                self.position = TrackDuration::default();
                self.position_ms = 0;
                match t.as_ref() {
                    Some(track) if self.lyrics.visible => {
                        if self.lyrics.video_id.as_ref() != Some(&track.video_id) {
                            self.lyrics.video_id = Some(track.video_id.clone());
                            self.lyrics.loading = true;
                            self.lyrics.lyrics = None;
                            self.lyrics.error = None;
                            self.lyrics.scroll = 0;
                            self.lyrics.follow_sync = true;
                        }
                    }
                    _ => {
                        self.lyrics.video_id = None;
                        self.lyrics.loading = false;
                        self.lyrics.lyrics = None;
                        self.lyrics.error = None;
                        self.lyrics.scroll = 0;
                        self.lyrics.follow_sync = true;
                    }
                }
                if let (
                    Some(Modal::Lyrics {
                        video_id,
                        title,
                        artist,
                        loading,
                        lyrics,
                        error,
                        scroll,
                        follow_sync,
                    }),
                    Some(track),
                ) = (self.modal.as_mut(), t.as_ref())
                    && *video_id != track.video_id
                {
                    *video_id = track.video_id.clone();
                    *title = track.title.clone();
                    *artist = track.artist_display();
                    *loading = true;
                    *lyrics = None;
                    *error = None;
                    *scroll = 0;
                    *follow_sync = true;
                }
            }
            PlayerEvent::Progress {
                position,
                position_ms,
                duration,
            } => {
                self.position = position;
                self.position_ms = position_ms;
                self.duration = duration;
            }
            PlayerEvent::VolumeChanged(v) => {
                self.volume = v;
                if v > 0 {
                    self.muted = false;
                }
            }
            PlayerEvent::ShuffleChanged(s) => self.shuffle = s,
            PlayerEvent::RepeatChanged(r) => self.repeat = r,
            PlayerEvent::QueueChanged { tracks, current } => {
                // The actor emits this before `TrackChanged`, so the old queue
                // and `queue_current` are still here. Follow playback only when
                // the cursor was parked on the playing entry: a cursor the user
                // moved elsewhere, another pane, or a focused sidebar must not
                // be stolen.
                let follows = self.pane == Pane::Queue
                    && self.focus == Focus::Main
                    && self.queue_current.is_some()
                    && self.queue_index_of_selected() == self.queue_current;
                self.queue = tracks;
                self.queue_current = current;
                if follows {
                    // `None` means the queue ran out; there is no new row to
                    // follow, so keep the cursor and let the clamp tidy bounds.
                    if let Some(current) = current
                        && let Some(row) = self.queue_row_of_index(current)
                    {
                        self.selected = row;
                    }
                }
                if self.pane == Pane::Queue {
                    self.clamp_selection();
                }
            }
            PlayerEvent::Error(m) => self.push_toast(ToastKind::Error, &m, self.elapsed_ms),
            PlayerEvent::TrackEnded(_) | PlayerEvent::QueueNearlyEnded(_) => {}
        }
    }

    /// Focus used for key resolution. Prompts and confirms require literal text;
    /// the playlist picker and lyrics overlay remain navigable.
    pub fn input_focus(&self) -> Focus {
        match self.modal {
            Some(Modal::Prompt { .. }) | Some(Modal::Confirm { .. }) => Focus::SearchInput,
            Some(Modal::PickPlaylist { .. } | Modal::Lyrics { .. } | Modal::Help) => Focus::Main,
            _ => self.focus,
        }
    }

    /// Row count of whatever the main pane is showing.
    pub fn list_len(&self) -> usize {
        match self.pane {
            Pane::Home => self.home_rows.len(),
            Pane::Playlists if self.open_playlist.is_some() => self.visible_track_count(),
            Pane::Playlists => self.visible_playlist_count(),
            Pane::Songs => self.visible_track_count(),
            Pane::Albums if self.open_album.is_some() => self.visible_track_count(),
            Pane::Albums => self.visible_album_count(),
            // An open artist shows their tracks; otherwise the list of artists.
            Pane::Artists if self.open_artist.is_some() => self.visible_track_count(),
            Pane::Artists => self.visible_artist_count(),
            // Search results are never filtered locally: the query already did it.
            Pane::Search => self.search_results.len(),
            Pane::Queue | Pane::Downloads => self.visible_track_count(),
        }
    }

    /// Unfiltered row count of whatever the main pane is showing (used to display
    /// `shown/total` filter match counts).
    pub fn unfiltered_list_len(&self) -> usize {
        match self.pane {
            Pane::Home => self.home_rows.len(),
            Pane::Playlists if self.open_playlist.is_some() => self.tracks.len(),
            Pane::Playlists => self.playlists.len(),
            Pane::Songs => self.tracks.len(),
            Pane::Albums if self.open_album.is_some() => self.album_tracks.len(),
            Pane::Albums => self.albums.len(),
            Pane::Artists if self.open_artist.is_some() => self.artist_tracks.len(),
            Pane::Artists => self.artists.len(),
            Pane::Search => self.search_results.len(),
            Pane::Queue => self.queue.len(),
            Pane::Downloads => self.downloaded_tracks.len(),
        }
    }

    /// Covers for exactly the rows in the current scroll window, already sized
    /// through [`row::thumbnail_key`] so a fetch matches what the renderer draws.
    ///
    /// Uses zero-allocation slicing when unfiltered and deduplicates raw URLs
    /// before rewriting size parameters.
    pub fn visible_row_thumbnails(&self) -> Vec<String> {
        if self.viewport_rows == 0 {
            return Vec::new();
        }
        let len = self.list_len();
        if len == 0 {
            return Vec::new();
        }
        let (start, end) =
            tracklist::visible_window(self.selected, self.scroll_offset, self.viewport_rows, len);
        if start >= end {
            return Vec::new();
        }

        fn push_url<'a>(
            seen_raw: &mut HashSet<&'a str>,
            covers: &mut Vec<String>,
            url: Option<&'a str>,
        ) {
            if let Some(u) = url {
                let trimmed = u.trim();
                if !trimmed.is_empty() && seen_raw.insert(trimmed) {
                    covers.push(row::thumbnail_key(trimmed));
                }
            }
        }

        let mut seen_raw: HashSet<&str> = HashSet::with_capacity(end - start);
        let mut covers = Vec::with_capacity(end - start);

        let is_track_pane = matches!(
            self.pane,
            Pane::Songs | Pane::Search | Pane::Queue | Pane::Downloads
        ) || (self.pane == Pane::Playlists && self.open_playlist.is_some())
            || (self.pane == Pane::Albums && self.open_album.is_some())
            || (self.pane == Pane::Artists && self.open_artist.is_some());

        if self.pane == Pane::Home {
            for r in self.home_rows.get(start..end).unwrap_or(&[]) {
                if let HomeRow::Item(item) = r {
                    push_url(&mut seen_raw, &mut covers, item.thumbnail_url.as_deref());
                }
            }
        } else if is_track_pane {
            let src = self.unfiltered_tracks();
            if self.filter.is_empty() {
                for t in src.get(start..end).unwrap_or(&[]) {
                    push_url(&mut seen_raw, &mut covers, t.thumbnail_url.as_deref());
                }
            } else {
                let needle_folded = self.folded_filter_needle();
                for t in src
                    .iter()
                    .filter(|t| self.track_matches_filter_folded(t, needle_folded.as_deref()))
                    .skip(start)
                    .take(end - start)
                {
                    push_url(&mut seen_raw, &mut covers, t.thumbnail_url.as_deref());
                }
            }
        } else if self.pane == Pane::Playlists {
            if self.filter.is_empty() {
                for p in self.playlists.get(start..end).unwrap_or(&[]) {
                    push_url(&mut seen_raw, &mut covers, p.thumbnail_url.as_deref());
                }
            } else {
                let needle_folded = self.folded_filter_needle();
                for p in self
                    .playlists
                    .iter()
                    .filter(|p| {
                        contains_ignore_case_folded(
                            &p.title,
                            &self.filter,
                            needle_folded.as_deref(),
                        )
                    })
                    .skip(start)
                    .take(end - start)
                {
                    push_url(&mut seen_raw, &mut covers, p.thumbnail_url.as_deref());
                }
            }
        } else if self.pane == Pane::Albums {
            if self.filter.is_empty() {
                for a in self.albums.get(start..end).unwrap_or(&[]) {
                    push_url(&mut seen_raw, &mut covers, a.thumbnail_url.as_deref());
                }
            } else {
                let needle_folded = self.folded_filter_needle();
                for a in self
                    .albums
                    .iter()
                    .filter(|a| self.album_matches_folded(a, needle_folded.as_deref()))
                    .skip(start)
                    .take(end - start)
                {
                    push_url(&mut seen_raw, &mut covers, a.thumbnail_url.as_deref());
                }
            }
        } else if self.pane == Pane::Artists {
            if self.filter.is_empty() {
                for a in self.artists.get(start..end).unwrap_or(&[]) {
                    push_url(&mut seen_raw, &mut covers, a.thumbnail_url.as_deref());
                }
            } else {
                let needle_folded = self.folded_filter_needle();
                for a in self
                    .artists
                    .iter()
                    .filter(|a| {
                        contains_ignore_case_folded(&a.name, &self.filter, needle_folded.as_deref())
                    })
                    .skip(start)
                    .take(end - start)
                {
                    push_url(&mut seen_raw, &mut covers, a.thumbnail_url.as_deref());
                }
            }
        }

        covers
    }

    /// True when a filter is narrowing the rows on screen.
    pub fn is_filtering(&self) -> bool {
        !self.filter.is_empty()
    }

    /// What to show when the current pane has no rows.
    ///
    /// Distinguishes no filter matches, loading, and genuinely empty panes.
    pub fn empty_message(&self) -> &'static str {
        // A filter with no hits is the same story in every pane, and it is the
        // reason most likely to look like a bug — so it wins over the rest.
        if self.is_filtering() {
            return "No matches — Esc clears the filter";
        }
        if self.loading {
            return "Loading…";
        }
        match self.pane {
            Pane::Home => "No recommendations yet",
            Pane::Playlists if self.open_playlist.is_some() => "This playlist is empty",
            Pane::Playlists => "No playlists — press N to create one",
            Pane::Songs => "No liked songs yet",
            Pane::Albums if self.open_album.is_some() => "No songs in this album",
            Pane::Albums => "No saved albums",
            Pane::Artists if self.open_artist.is_some() => "No tracks for this artist",
            Pane::Artists if self.artist_search_active && self.search_query.trim().is_empty() => {
                "Type an artist name to search YouTube Music"
            }
            Pane::Artists if self.artist_search_active => "No artists found",
            Pane::Artists => "No followed artists — press S to search",
            Pane::Search if self.search_query.trim().is_empty() => "Type to search YouTube Music",
            Pane::Search => "No matches",
            Pane::Queue => "Queue is empty — press a on a track to add it",
            Pane::Downloads => "No downloaded tracks — press d on a track to download it",
        }
    }

    /// The art URL for what is playing, at a size that can fill the panel.
    /// Fetch and cache must use this same upsized URL because image rendering
    /// does not upscale YouTube's default 120px thumbnail.
    pub fn art_url(&self) -> Option<String> {
        Some(ytm_core::mapping::thumbnail_at_size(
            self.now_playing.as_ref()?.thumbnail_url.as_deref()?,
            ART_PX,
        ))
    }

    /// Queue index of a visible row, or `None` when this is not the queue.
    /// Maps filtered rows to real queue positions. Position is required because
    /// duplicate video ids are valid in the queue.
    pub fn queue_index_of_row(&self, row: usize) -> Option<usize> {
        if self.pane != Pane::Queue {
            return None;
        }
        if !self.is_filtering() {
            return (row < self.queue.len()).then_some(row);
        }
        self.queue
            .iter()
            .enumerate()
            .filter(|(_, t)| self.track_matches_filter(t))
            .map(|(i, _)| i)
            .nth(row)
    }

    /// Queue index of the row under the cursor.
    pub fn queue_index_of_selected(&self) -> Option<usize> {
        self.queue_index_of_row(self.selected)
    }

    /// Visible row for a real queue index — the inverse of
    /// [`Self::queue_index_of_row`]. Matching occurrences are counted in queue
    /// order, so a duplicated id resolves to the row holding *that* occurrence
    /// rather than the first copy of the same track.
    fn queue_row_of_index(&self, index: usize) -> Option<usize> {
        if self.pane != Pane::Queue {
            return None;
        }
        let track = self.queue.get(index)?;
        if !self.is_filtering() {
            return Some(index);
        }
        self.track_matches_filter(track).then(|| {
            self.queue[..index]
                .iter()
                .filter(|t| self.track_matches_filter(t))
                .count()
        })
    }

    /// The row `selected` would have if the filter were cleared.
    fn unfiltered_index_of_selected(&self) -> usize {
        if !self.is_filtering() {
            return self.selected;
        }
        let nth = self.selected;
        let found = match self.pane {
            // Home is never filtered, so the row index already is the real one.
            Pane::Home => Some(nth),
            Pane::Playlists if self.open_playlist.is_none() => self
                .playlists
                .iter()
                .enumerate()
                .filter(|(_, p)| self.matches_filter(&p.title))
                .map(|(i, _)| i)
                .nth(nth),
            Pane::Albums if self.open_album.is_none() => self
                .albums
                .iter()
                .enumerate()
                .filter(|(_, a)| self.album_matches(a))
                .map(|(i, _)| i)
                .nth(nth),
            Pane::Artists if self.open_artist.is_none() => self
                .artists
                .iter()
                .enumerate()
                .filter(|(_, a)| self.matches_filter(&a.name))
                .map(|(i, _)| i)
                .nth(nth),
            // Every track pane, including an open playlist or artist.
            _ => {
                let src = self.unfiltered_tracks();
                src.iter()
                    .enumerate()
                    .filter(|(_, t)| self.track_matches_filter(t))
                    .map(|(i, _)| i)
                    .nth(nth)
            }
        };
        // Nothing matched (a filter with no hits, cleared while empty): the top is
        // the only index certain to be in range.
        found.unwrap_or(0)
    }

    /// Visible row for an index in the unfiltered source.
    fn visible_index_of_unfiltered(&self, target: usize) -> Option<usize> {
        if !self.is_filtering() {
            return (target < self.list_len()).then_some(target);
        }
        match self.pane {
            Pane::Home => (target < self.home_rows.len()).then_some(target),
            Pane::Playlists if self.open_playlist.is_none() => self
                .playlists
                .iter()
                .enumerate()
                .filter(|(_, p)| self.matches_filter(&p.title))
                .position(|(i, _)| i == target),
            Pane::Albums if self.open_album.is_none() => self
                .albums
                .iter()
                .enumerate()
                .filter(|(_, a)| self.album_matches(a))
                .position(|(i, _)| i == target),
            Pane::Artists if self.open_artist.is_none() => self
                .artists
                .iter()
                .enumerate()
                .filter(|(_, a)| self.matches_filter(&a.name))
                .position(|(i, _)| i == target),
            _ => self
                .unfiltered_tracks()
                .iter()
                .enumerate()
                .filter(|(_, t)| self.track_matches_filter(t))
                .position(|(i, _)| i == target),
        }
    }

    /// Whether the filter row is visible, including after input loses focus.
    pub fn filter_row_visible(&self) -> bool {
        self.focus == Focus::FilterInput || self.is_filtering()
    }

    /// Whether the track header is drawn; shared by layout and click geometry.
    ///
    /// The two-line row replaced the separate `Title / Artist / Time` header,
    /// so there is no header row any more and this is always `false`. The API
    /// stays because the event loop still passes it through the layout and
    /// click math; removing it would touch call sites owned by the row work.
    pub fn column_header_visible(&self) -> bool {
        false
    }

    /// Whether a query row is drawn; Artists uses it only for online search.
    pub fn search_row_visible(&self) -> bool {
        match self.pane {
            Pane::Search => true,
            // Not once an artist is open: that is a track list, and the row
            // would claim a search is still on screen to leave.
            Pane::Artists => self.artist_search_active && self.open_artist.is_none(),
            _ => false,
        }
    }

    fn folded_filter_needle(&self) -> Option<String> {
        (!self.filter.is_empty() && !self.filter.is_ascii()).then(|| self.filter.to_lowercase())
    }

    /// Does this text survive the filter? Case-insensitive substring.
    fn matches_filter(&self, text: &str) -> bool {
        if self.filter.is_empty() {
            return true;
        }
        let folded = self.folded_filter_needle();
        contains_ignore_case_folded(text, &self.filter, folded.as_deref())
    }

    /// Count filtered tracks without cloning the list on every frame.
    pub fn visible_track_count(&self) -> usize {
        let source = self.unfiltered_tracks();
        if self.filter.is_empty() {
            return source.len();
        }
        let folded = self.folded_filter_needle();
        source
            .iter()
            .filter(|t| self.track_matches_filter_folded(t, folded.as_deref()))
            .count()
    }

    fn track_matches_filter_folded(&self, t: &Track, folded_needle: Option<&str>) -> bool {
        contains_ignore_case_folded(&t.title, &self.filter, folded_needle)
            || t.artists
                .iter()
                .any(|a| contains_ignore_case_folded(a, &self.filter, folded_needle))
            || t.album
                .as_deref()
                .is_some_and(|a| contains_ignore_case_folded(a, &self.filter, folded_needle))
    }

    /// Does this track survive the filter? Title, artist, or album.
    fn track_matches_filter(&self, t: &Track) -> bool {
        let folded = self.folded_filter_needle();
        self.track_matches_filter_folded(t, folded.as_deref())
    }

    /// Zero-allocation O(1) track lookup when unfiltered, or filtered `nth`.
    pub fn visible_track_at(&self, idx: usize) -> Option<&Track> {
        let source = self.unfiltered_tracks();
        if self.filter.is_empty() {
            return source.get(idx);
        }
        let folded = self.folded_filter_needle();
        source
            .iter()
            .filter(|t| self.track_matches_filter_folded(t, folded.as_deref()))
            .nth(idx)
    }

    /// Visible tracks, borrowed: the render path calls this when filtering.
    pub fn visible_tracks(&self) -> Vec<&Track> {
        let source = self.unfiltered_tracks();
        if self.filter.is_empty() {
            return source.iter().collect();
        }
        let folded = self.folded_filter_needle();
        source
            .iter()
            .filter(|t| self.track_matches_filter_folded(t, folded.as_deref()))
            .collect()
    }

    /// Which track list this pane draws from, before filtering.
    pub fn unfiltered_tracks(&self) -> &[Track] {
        match self.pane {
            Pane::Artists if self.open_artist.is_some() => &self.artist_tracks,
            Pane::Albums if self.open_album.is_some() => &self.album_tracks,
            Pane::Search => &self.search_results,
            Pane::Queue => &self.queue,
            Pane::Downloads => &self.downloaded_tracks,
            _ => &self.tracks,
        }
    }

    fn visible_playlist_count(&self) -> usize {
        if self.filter.is_empty() {
            return self.playlists.len();
        }
        let folded = self.folded_filter_needle();
        self.playlists
            .iter()
            .filter(|p| contains_ignore_case_folded(&p.title, &self.filter, folded.as_deref()))
            .count()
    }

    fn visible_album_count(&self) -> usize {
        if self.filter.is_empty() {
            return self.albums.len();
        }
        let folded = self.folded_filter_needle();
        self.albums
            .iter()
            .filter(|a| self.album_matches_folded(a, folded.as_deref()))
            .count()
    }

    fn visible_artist_count(&self) -> usize {
        if self.filter.is_empty() {
            return self.artists.len();
        }
        let folded = self.folded_filter_needle();
        self.artists
            .iter()
            .filter(|a| contains_ignore_case_folded(&a.name, &self.filter, folded.as_deref()))
            .count()
    }

    fn album_matches_folded(&self, a: &Album, folded_needle: Option<&str>) -> bool {
        contains_ignore_case_folded(&a.title, &self.filter, folded_needle)
            || a.artists
                .iter()
                .any(|x| contains_ignore_case_folded(x, &self.filter, folded_needle))
    }

    fn album_matches(&self, a: &Album) -> bool {
        let folded = self.folded_filter_needle();
        self.album_matches_folded(a, folded.as_deref())
    }

    pub fn visible_playlists(&self) -> Vec<&Playlist> {
        if self.filter.is_empty() {
            return self.playlists.iter().collect();
        }
        let folded = self.folded_filter_needle();
        self.playlists
            .iter()
            .filter(|p| contains_ignore_case_folded(&p.title, &self.filter, folded.as_deref()))
            .collect()
    }

    pub fn visible_albums(&self) -> Vec<&Album> {
        if self.filter.is_empty() {
            return self.albums.iter().collect();
        }
        let folded = self.folded_filter_needle();
        self.albums
            .iter()
            .filter(|a| self.album_matches_folded(a, folded.as_deref()))
            .collect()
    }

    pub fn visible_artists(&self) -> Vec<&Artist> {
        if self.filter.is_empty() {
            return self.artists.iter().collect();
        }
        let folded = self.folded_filter_needle();
        self.artists
            .iter()
            .filter(|a| contains_ignore_case_folded(&a.name, &self.filter, folded.as_deref()))
            .collect()
    }

    pub fn visible_playlist_at(&self, idx: usize) -> Option<&Playlist> {
        if self.filter.is_empty() {
            return self.playlists.get(idx);
        }
        let folded = self.folded_filter_needle();
        self.playlists
            .iter()
            .filter(|p| contains_ignore_case_folded(&p.title, &self.filter, folded.as_deref()))
            .nth(idx)
    }

    pub fn visible_album_at(&self, idx: usize) -> Option<&Album> {
        if self.filter.is_empty() {
            return self.albums.get(idx);
        }
        let folded = self.folded_filter_needle();
        self.albums
            .iter()
            .filter(|a| self.album_matches_folded(a, folded.as_deref()))
            .nth(idx)
    }

    pub fn visible_artist_at(&self, idx: usize) -> Option<&Artist> {
        if self.filter.is_empty() {
            return self.artists.get(idx);
        }
        let folded = self.folded_filter_needle();
        self.artists
            .iter()
            .filter(|a| contains_ignore_case_folded(&a.name, &self.filter, folded.as_deref()))
            .nth(idx)
    }

    /// The artist under the cursor, when the Artists pane is showing the list.
    pub fn selected_artist(&self) -> Option<Artist> {
        (self.pane == Pane::Artists && self.open_artist.is_none())
            .then(|| self.visible_artist_at(self.selected).cloned())
            .flatten()
    }

    /// The home row under the cursor.
    pub fn selected_home_item(&self) -> Option<&HomeItem> {
        match self.home_rows.get(self.selected)? {
            HomeRow::Item(i) => Some(i),
            HomeRow::Heading(_) => None,
        }
    }

    pub fn begin_artist_search(&mut self) {
        self.close_open_artist();
        if !self.artist_search_active {
            self.saved_song_query = std::mem::take(&mut self.search_query);
            self.artist_search_active = true;
            self.artists.clear();
            self.selected = 0;
            self.scroll_offset = 0;
        }
        self.focus = Focus::SearchInput;
        self.search_cursor = self.search_query.len();
    }

    /// Leave artist search so the next load restores followed artists.
    /// Returns false when no search was active.
    pub fn close_artist_search(&mut self) -> bool {
        if !self.artist_search_active {
            return false;
        }
        self.artist_search_active = false;
        self.artists.clear();
        self.search_query = std::mem::take(&mut self.saved_song_query);
        self.search_cursor = self.search_query.len();
        self.selected = 0;
        self.scroll_offset = 0;
        self.focus = Focus::Main;
        true
    }

    /// The album under the cursor, when the Albums pane is showing the list.
    pub fn selected_album(&self) -> Option<Album> {
        (self.pane == Pane::Albums && self.open_album.is_none())
            .then(|| self.visible_album_at(self.selected).cloned())
            .flatten()
    }

    /// Leave an open album, clearing its rows and stale selection.
    /// Returns false when there was no level to leave.
    pub fn close_open_album(&mut self) -> bool {
        if self.pane != Pane::Albums || self.open_album.is_none() {
            return false;
        }
        let opened = self.open_album.take().map(|(id, _)| id);
        self.album_tracks.clear();
        if self.album_tracks.capacity() > 128 {
            self.album_tracks.shrink_to_fit();
        }
        self.selected = opened
            .as_ref()
            .and_then(|id| self.visible_albums().iter().position(|a| &a.id == id))
            .unwrap_or(0);
        self.scroll_offset = 0;
        self.clear_marks();
        true
    }

    pub fn close_open_artist(&mut self) -> bool {
        if self.pane != Pane::Artists || self.open_artist.is_none() {
            return false;
        }
        let opened = self.open_artist.take().map(|(id, _)| id);
        self.artist_tracks.clear();
        if self.artist_tracks.capacity() > 128 {
            self.artist_tracks.shrink_to_fit();
        }
        self.selected = opened
            .as_ref()
            .and_then(|id| self.visible_artists().iter().position(|a| &a.id == id))
            .unwrap_or(0);
        self.scroll_offset = 0;
        self.clear_marks();
        true
    }

    /// Replace the feed's shelves, flattened into rows with their headings.
    pub fn set_home_shelves(&mut self, shelves: Vec<HomeShelf>) {
        self.home_rows = shelves
            .into_iter()
            .flat_map(|s| {
                std::iter::once(HomeRow::Heading(s.title))
                    .chain(s.items.into_iter().map(HomeRow::Item))
            })
            .collect();
        // A heading under the cursor has no Enter behaviour, so start on a real
        // row.
        self.selected = self.next_selectable(0, 1).unwrap_or(0);
    }

    /// The next row at or after `from` that is not a heading, walking `step`.
    fn next_selectable(&self, from: usize, step: isize) -> Option<usize> {
        if self.pane != Pane::Home {
            return Some(from);
        }
        let n = self.home_rows.len();
        if n == 0 {
            return None;
        }
        let mut i = from as isize;
        while i >= 0 && (i as usize) < n {
            if matches!(self.home_rows.get(i as usize), Some(HomeRow::Item(_))) {
                return Some(i as usize);
            }
            i += step;
        }
        None
    }

    /// Rows on screen, floored so a list stays navigable before the first frame
    /// has reported a real height.
    fn page_height(&self) -> usize {
        self.viewport_rows.max(1)
    }

    /// How far a page key moves: half a screen, like vim's Ctrl+D.
    fn page_step(&self) -> usize {
        (self.page_height() / 2).max(1)
    }

    /// Centre the selected row, clamped to avoid padding at either end.
    pub fn center_on_cursor(&mut self) {
        let height = self.page_height();
        let max_start = self.list_len().saturating_sub(height);
        self.scroll_offset = self.selected.saturating_sub(height / 2).min(max_start);
    }

    /// Select and reveal the playing row without changing playback, and re-sync
    /// docked lyrics if manually scrolled.
    pub fn focus_current(&mut self) {
        let resynced_lyrics = self.lyrics.visible && !self.lyrics.follow_sync;
        if resynced_lyrics {
            self.lyrics.follow_sync = true;
        }
        let track_pane = matches!(
            self.pane,
            Pane::Songs | Pane::Search | Pane::Queue | Pane::Downloads
        ) || self.pane == Pane::Playlists && self.open_playlist.is_some()
            || self.pane == Pane::Albums && self.open_album.is_some()
            || self.pane == Pane::Artists && self.open_artist.is_some();
        if !track_pane {
            return;
        }
        let target = if self.pane == Pane::Queue {
            self.queue_current.filter(|i| *i < self.queue.len())
        } else {
            let Some(playing) = self.now_playing.as_ref() else {
                return;
            };
            self.unfiltered_tracks()
                .iter()
                .position(|t| t.video_id == playing.video_id)
        };
        let Some(target) = target else {
            if !resynced_lyrics && self.now_playing.is_some() {
                self.push_toast(
                    ToastKind::Info,
                    "Playing track is not in this list",
                    self.elapsed_ms,
                );
            }
            return;
        };

        let visible = self.visible_index_of_unfiltered(target).or_else(|| {
            self.filter.clear();
            self.filter_cursor = None;
            self.visible_index_of_unfiltered(target)
        });
        if let Some(row) = visible {
            self.selected = row;
            self.focus = Focus::Main;
            self.center_on_cursor();
        }
    }

    /// Scroll the view a wheel notch, keeping the cursor inside it.
    fn scroll_by(&mut self, down: bool) {
        let n = self.list_len();
        if n == 0 {
            return;
        }
        let height = self.page_height();
        let max_start = n.saturating_sub(height);
        // Start from the actual rendered window top so wheel scrolling after
        // keyboard navigation does not teleport back to a stale `scroll_offset`.
        let current_top = tracklist::visible_window(self.selected, self.scroll_offset, height, n).0;
        self.scroll_offset = if down {
            (current_top + WHEEL_ROWS).min(max_start)
        } else {
            current_top.saturating_sub(WHEEL_ROWS)
        };
        // Keep the cursor on a visible row rather than letting it drift off the
        // top or bottom of the window.
        let last_visible = (self.scroll_offset + height - 1).min(n - 1);
        self.selected = self.selected.clamp(self.scroll_offset, last_visible);
        self.skip_headings(true);
    }

    /// Step off a Home heading, reversing direction at the list boundary.
    fn skip_headings(&mut self, forward: bool) {
        if self.pane != Pane::Home {
            return;
        }
        let step = if forward { 1 } else { -1 };
        if let Some(i) = self.next_selectable(self.selected, step) {
            self.selected = i;
        } else if let Some(i) = self.next_selectable(self.selected, -step) {
            self.selected = i;
        }
    }

    pub fn select_next(&mut self) {
        let n = self.list_len();
        if n > 0 {
            self.selected = (self.selected + 1).min(n - 1);
            self.skip_headings(true);
        }
    }

    pub fn select_prev(&mut self) {
        self.selected = self.selected.saturating_sub(1);
        self.skip_headings(false);
    }

    /// Leave an open playlist, clearing its rows and stale selection.
    /// Returns false when there was no level to leave.
    pub fn close_open_playlist(&mut self) -> bool {
        if self.pane != Pane::Playlists || self.open_playlist.is_none() {
            return false;
        }
        let opened = self.open_playlist.take();
        self.tracks.clear();
        // Going back one level should land on the row that was opened. The id
        // lookup runs against the *visible* list so an active filter maps it to
        // the row actually on screen; a playlist that is no longer there falls
        // back to the top rather than leaving a dangling index.
        self.selected = opened
            .as_ref()
            .and_then(|id| self.visible_playlists().iter().position(|p| &p.id == id))
            .unwrap_or(0);
        self.scroll_offset = 0;
        self.clear_marks();
        true
    }

    /// Clear marked tracks and reset visual mode state.
    pub fn clear_marks(&mut self) {
        self.marked.clear();
        self.visual_anchor = None;
        self.marks_before_visual.clear();
        if self.marks_before_visual.capacity() > 128 {
            self.marks_before_visual.shrink_to_fit();
        }
    }

    /// Ensure `selected` and `scroll_offset` remain within the bounds of the
    /// current pane's items.
    pub fn clamp_selection(&mut self) {
        let n = self.list_len();
        if n == 0 {
            self.selected = 0;
            self.scroll_offset = 0;
        } else {
            if self.selected >= n {
                self.selected = n - 1;
            }
            let max_scroll = n.saturating_sub(1);
            self.scroll_offset = self.scroll_offset.min(max_scroll);
        }
    }

    /// Say why an account feature is unavailable, naming the exact config key.
    pub fn guest_refusal(&mut self, label: &str) {
        self.push_toast(
            ToastKind::Error,
            &format!("sign in to use {label}: set auth.cookie_file in config.toml"),
            self.elapsed_ms,
        );
    }

    /// Jump to the nth source; out-of-range numbers are ignored, not clamped.
    pub fn goto_source(&mut self, n: u8) {
        let Some(idx) = (n as usize).checked_sub(1) else {
            return;
        };
        let Some(pane) = PANE_ORDER.get(idx).copied() else {
            return;
        };
        if self.guest && pane.requires_auth() {
            self.guest_refusal(crate::widgets::sidebar::SOURCES[idx].1);
            return;
        }
        self.sidebar_selected = idx;
        self.set_pane(pane);
        // Land in the list, not on the sidebar — the number key already said
        // which source, so stopping at the sidebar would need a second key.
        self.focus_list();
    }

    /// Guests search public artist pages instead of loading followed artists.
    pub fn focus_list(&mut self) {
        if self.guest && self.pane == Pane::Artists {
            self.begin_artist_search();
            return;
        }
        self.focus = if self.pane == Pane::Search {
            // Otherwise letters would scroll instead of typing a query.
            Focus::SearchInput
        } else {
            Focus::Main
        };
    }

    pub fn set_pane(&mut self, p: Pane) {
        if self.guest && p.requires_auth() {
            return;
        }
        // Artists borrows Search's query buffer, so restore it when leaving.
        if self.pane == Pane::Artists && p != Pane::Artists {
            if self.guest {
                self.close_open_artist();
            }
            self.close_artist_search();
        }
        self.pane = p;
        if let Some(idx) = PANE_ORDER.iter().position(|x| *x == p) {
            self.sidebar_selected = idx;
        }
        self.selected = 0;
        // The filter narrows one pane's rows. Carrying it across would hide
        // rows in the new pane for a reason the user cannot see.
        self.filter.clear();
        self.filter_cursor = None;
        self.scroll_offset = 0;
        self.clear_marks();
    }

    pub fn push_toast(&mut self, kind: ToastKind, text: &str, now_ms: u64) {
        const MAX_TOASTS: usize = 16;
        let clean = if text.contains(['\n', '\r', '\t']) {
            text.replace(['\n', '\r', '\t'], " ")
        } else {
            text.to_owned()
        };
        // A mode switch only describes the current state. Repeated messages
        // refresh their timer without hiding distinct failures.
        self.toasts
            .retain(|old| old.kind != kind || (kind != ToastKind::Info && old.text != clean));
        self.toasts.push(Toast {
            kind,
            text: clean,
            born_ms: now_ms,
        });
        if self.toasts.len() > MAX_TOASTS {
            let drop_n = self.toasts.len() - MAX_TOASTS;
            self.toasts.drain(..drop_n);
        }
    }

    pub fn expire_toasts(&mut self, now_ms: u64) {
        self.toasts
            .retain(|t| now_ms.saturating_sub(t.born_ms) < TOAST_TTL_MS);
    }

    /// Apply an optimistic edit locally and return its token (FR-C6).
    pub fn begin_mutation(&mut self, m: Mutation) -> u64 {
        let token = self.pending.next_token();
        match &m {
            Mutation::CreatePlaylist { temp } => self.playlists.push(temp.clone()),
            Mutation::RenamePlaylist { id, next, .. } => {
                if let Some(p) = self.playlists.iter_mut().find(|p| &p.id == id) {
                    p.title = next.clone();
                }
            }
            Mutation::DeletePlaylist { id, .. } => {
                self.playlists.retain(|p| &p.id != id);
                if self.pane == Pane::Playlists && self.open_playlist.is_none() {
                    self.clamp_selection();
                }
            }
            // Nothing local to show: the tracks were added to a playlist that
            // is not necessarily the one on screen.
            Mutation::AddTracks { .. } => {}
            Mutation::RemoveTracks { removed, .. } => {
                // Match by SetVideoId when available so removing one duplicate
                // occurrence in a playlist does not hide every other copy.
                let drop_set: HashSet<&SetVideoId> = removed
                    .iter()
                    .filter_map(|(_, t)| t.set_video_id.as_ref())
                    .collect();
                let drop_vid: HashSet<&VideoId> = removed
                    .iter()
                    .filter(|(_, t)| t.set_video_id.is_none())
                    .map(|(_, t)| &t.video_id)
                    .collect();
                self.tracks.retain(|t| {
                    if let Some(svid) = &t.set_video_id
                        && drop_set.contains(svid)
                    {
                        return false;
                    }
                    !drop_vid.contains(&t.video_id)
                });
                if self.pane == Pane::Playlists && self.open_playlist.is_some() {
                    self.clamp_selection();
                }
            }
        }
        self.pending.insert(token, m);
        token
    }

    /// The server accepted it. For a create, swap the temp id for the real one.
    pub fn commit(&mut self, token: u64, real_id: Option<PlaylistId>) {
        if let Some(Mutation::CreatePlaylist { temp }) = self.pending.take(token)
            && let Some(real) = real_id
            && let Some(p) = self.playlists.iter_mut().find(|p| p.id == temp.id)
        {
            p.id = real;
        }
    }

    /// Undo a rejected edit by token; responses may arrive out of order.
    pub fn rollback(&mut self, token: u64) {
        let Some(m) = self.pending.take(token) else {
            return;
        };
        match m {
            Mutation::CreatePlaylist { temp } => self.playlists.retain(|p| p.id != temp.id),
            Mutation::RenamePlaylist { id, previous, .. } => {
                if let Some(p) = self.playlists.iter_mut().find(|p| p.id == id) {
                    p.title = previous;
                }
            }
            Mutation::DeletePlaylist {
                index, snapshot, ..
            } => {
                let at = index.min(self.playlists.len());
                self.playlists.insert(at, snapshot);
            }
            Mutation::AddTracks { .. } => {}
            Mutation::RemoveTracks { playlist, removed } => {
                // Only re-insert if the user has not switched away to Fav or
                // another playlist (unit tests on Default pane still exercise rollback).
                let same_view = self.open_playlist.as_ref() == Some(&playlist)
                    || (self.open_playlist.is_none()
                        && !matches!(self.pane, Pane::Songs | Pane::Playlists));
                if same_view {
                    for (idx, track) in removed {
                        let at = idx.min(self.tracks.len());
                        self.tracks.insert(at, track);
                    }
                }
            }
        }
    }

    /// Caret clamped to a valid char boundary after external query changes.
    fn clamped_cursor(&self) -> usize {
        crate::util::text::clamp_char_boundary(&self.search_query, self.search_cursor)
    }

    /// Visible track rows, shared by selection and bulk actions.
    pub fn track_rows(&self) -> Vec<Track> {
        match self.pane {
            // The home feed's playable cards, in the order they are drawn, so a
            // visual range or a bulk add matches what is on screen.
            Pane::Home => self
                .home_rows
                .iter()
                .filter_map(|r| match r {
                    HomeRow::Item(i) => match &i.target {
                        HomeTarget::Track(v) => Some(Track {
                            video_id: v.clone(),
                            set_video_id: None,
                            title: i.title.clone(),
                            artists: if i.subtitle.is_empty() {
                                Vec::new()
                            } else {
                                vec![i.subtitle.clone()]
                            },
                            album: None,
                            duration: TrackDuration::from_secs(0),
                            thumbnail_url: i.thumbnail_url.clone(),
                            is_explicit: false,
                        }),
                        _ => None,
                    },
                    HomeRow::Heading(_) => None,
                })
                .collect(),
            Pane::Search | Pane::Queue | Pane::Songs | Pane::Downloads => {
                self.visible_tracks().into_iter().cloned().collect()
            }
            Pane::Playlists if self.open_playlist.is_some() => {
                self.visible_tracks().into_iter().cloned().collect()
            }
            Pane::Albums if self.open_album.is_some() => {
                self.visible_tracks().into_iter().cloned().collect()
            }
            Pane::Artists if self.open_artist.is_some() => {
                self.visible_tracks().into_iter().cloned().collect()
            }
            Pane::Playlists | Pane::Albums | Pane::Artists => Vec::new(),
        }
    }

    /// Toggle an anchored range; closing keeps marks, while Esc restores them.
    pub fn toggle_visual(&mut self) {
        if self.visual_anchor.is_some() {
            self.visual_anchor = None;
            self.marks_before_visual.clear();
            if self.marks_before_visual.capacity() > 128 {
                self.marks_before_visual.shrink_to_fit();
            }
            return;
        }
        // Nothing to anchor to on an empty list, and an anchor into a list with
        // no rows would mark by coincidence once one loaded.
        if self.selected_track().is_none() {
            return;
        }
        // Remembered so extending, shrinking, or cancelling the range can be
        // recomputed from scratch without discarding marks made by hand.
        self.marks_before_visual = self.marked.clone();
        self.visual_anchor = Some(self.selected);
        self.refresh_visual_marks();
    }

    /// Leave visual mode and put the marks back as they were when it started.
    pub fn cancel_visual(&mut self) {
        if self.visual_anchor.take().is_some() {
            self.marked = std::mem::take(&mut self.marks_before_visual);
        }
    }

    /// Recompute the range so walking back unmarks overshot rows — slicing only
    /// `lo..=hi` rather than cloning every `VideoId` in the pane on every step.
    pub fn refresh_visual_marks(&mut self) {
        let Some(anchor) = self.visual_anchor else {
            return;
        };
        if self.pane == Pane::Home {
            if self.home_rows.is_empty() {
                return;
            }
            let last = self.home_rows.len() - 1;
            let a = anchor.min(last);
            let b = self.selected.min(last);
            let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
            self.marked = self.marks_before_visual.clone();
            for r in &self.home_rows[lo..=hi] {
                if let HomeRow::Item(HomeItem {
                    target: HomeTarget::Track(v),
                    ..
                }) = r
                {
                    self.marked.insert(v.clone());
                }
            }
            return;
        }

        let is_track_pane = matches!(
            self.pane,
            Pane::Search | Pane::Queue | Pane::Songs | Pane::Downloads
        ) || (self.pane == Pane::Playlists && self.open_playlist.is_some())
            || (self.pane == Pane::Albums && self.open_album.is_some())
            || (self.pane == Pane::Artists && self.open_artist.is_some());
        if !is_track_pane {
            return;
        }

        let total = self.visible_track_count();
        if total == 0 {
            return;
        }
        let last = total - 1;
        let a = anchor.min(last);
        let b = self.selected.min(last);
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };

        let mut next_marks = self.marks_before_visual.clone();
        let src = self.unfiltered_tracks();
        if self.filter.is_empty() {
            for t in &src[lo..=hi] {
                next_marks.insert(t.video_id.clone());
            }
        } else {
            let folded = self.folded_filter_needle();
            for t in src
                .iter()
                .filter(|t| self.track_matches_filter_folded(t, folded.as_deref()))
                .skip(lo)
                .take(hi - lo + 1)
            {
                next_marks.insert(t.video_id.clone());
            }
        }
        self.marked = next_marks;
    }

    /// True while a range selection is being made — the status line says so.
    pub fn in_visual_mode(&self) -> bool {
        self.visual_anchor.is_some()
    }

    /// Mark or unmark the selected track for a bulk action (FR-C4).
    pub fn toggle_mark(&mut self) {
        let Some(id) = self.selected_track().map(|t| t.video_id) else {
            return;
        };
        if !self.marked.remove(&id) {
            self.marked.insert(id);
        }
    }

    /// Track under the cursor; pane matching excludes stale hidden tracks.
    pub fn selected_track(&self) -> Option<Track> {
        match self.pane {
            // A heading is not a track, and a card that opens a page is not one
            // either — Enter on those does something else entirely.
            Pane::Home => match &self.selected_home_item()?.target {
                HomeTarget::Track(_) => self.home_track_at(self.selected),
                _ => None,
            },
            Pane::Search | Pane::Queue | Pane::Songs | Pane::Downloads => {
                self.visible_track_at(self.selected).cloned()
            }
            // Only an open playlist shows tracks; the list of playlists does not.
            Pane::Playlists => self
                .open_playlist
                .is_some()
                .then(|| self.visible_track_at(self.selected).cloned())
                .flatten(),
            // Likewise an open artist.
            Pane::Artists => self
                .open_artist
                .is_some()
                .then(|| self.visible_track_at(self.selected).cloned())
                .flatten(),
            // Likewise an open album; the album list itself holds no tracks.
            Pane::Albums => self
                .open_album
                .is_some()
                .then(|| self.visible_track_at(self.selected).cloned())
                .flatten(),
        }
    }

    /// The home row at `idx` as a playable track, if it is one.
    fn home_track_at(&self, idx: usize) -> Option<Track> {
        let HomeRow::Item(i) = self.home_rows.get(idx)? else {
            return None;
        };
        let HomeTarget::Track(v) = &i.target else {
            return None;
        };
        Some(Track {
            video_id: v.clone(),
            set_video_id: None,
            title: i.title.clone(),
            artists: if i.subtitle.is_empty() {
                Vec::new()
            } else {
                vec![i.subtitle.clone()]
            },
            album: None,
            duration: TrackDuration::from_secs(0),
            thumbnail_url: i.thumbnail_url.clone(),
            is_explicit: false,
        })
    }

    pub fn selected_playlist(&self) -> Option<Playlist> {
        (self.pane == Pane::Playlists && self.open_playlist.is_none())
            .then(|| self.visible_playlist_at(self.selected).cloned())
            .flatten()
    }
}

fn clamp_opt_cursor(s: &str, cursor: Option<usize>) -> usize {
    match cursor {
        Some(c) => crate::util::text::clamp_char_boundary(s, c),
        None => s.len(),
    }
}

/// Case-insensitive substring test with a zero-allocation ASCII fast path and
/// optional pre-folded needle for Unicode text.
fn contains_ignore_case_folded(
    haystack: &str,
    needle: &str,
    pre_folded_needle: Option<&str>,
) -> bool {
    if needle.is_empty() {
        return true;
    }
    if haystack.is_ascii() && needle.is_ascii() {
        let h = haystack.as_bytes();
        let n = needle.as_bytes();
        if n.len() > h.len() {
            return false;
        }
        return h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n));
    }
    let hay = haystack.to_lowercase();
    match pre_folded_needle {
        Some(ndl) => hay.contains(ndl),
        None => hay.contains(&needle.to_lowercase()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ytm_core::{Album, AlbumId, Playlist, Track};

    #[test]
    fn guest_cannot_open_an_account_pane() {
        let mut state = AppState {
            guest: true,
            pane: Pane::Search,
            sidebar_selected: 5,
            ..Default::default()
        };
        state.goto_source(2);
        assert_eq!(state.pane, Pane::Search);
        assert_eq!(state.sidebar_selected, 5);
        assert_eq!(
            state.toasts.last().unwrap().text,
            "sign in to use Playlists: set auth.cookie_file in config.toml"
        );
    }

    #[test]
    fn guest_can_open_search_and_queue() {
        let mut state = AppState {
            guest: true,
            ..Default::default()
        };
        state.goto_source(6);
        assert_eq!(state.pane, Pane::Search);
        state.goto_source(7);
        assert_eq!(state.pane, Pane::Queue);
    }

    #[test]
    fn guest_tab_cycles_between_unauthenticated_panes() {
        let mut state = AppState {
            guest: true,
            pane: Pane::Search,
            ..Default::default()
        };
        state.apply_input(InputAction::NextPane);
        assert_eq!(state.pane, Pane::Queue);
        state.apply_input(InputAction::NextPane);
        assert_eq!(state.pane, Pane::Downloads);
        state.apply_input(InputAction::NextPane);
        assert_eq!(state.pane, Pane::Artists);
        assert_eq!(state.focus, Focus::SearchInput);
        state.apply_input(InputAction::NextPane);
        assert_eq!(state.pane, Pane::Search);
        state.apply_input(InputAction::PrevPane);
        assert_eq!(state.pane, Pane::Artists);
        state.apply_input(InputAction::PrevPane);
        assert_eq!(state.pane, Pane::Downloads);
        state.apply_input(InputAction::PrevPane);
        assert_eq!(state.pane, Pane::Queue);
    }

    #[test]
    fn starts_focused_on_the_sidebar_with_nothing_loaded() {
        let s = AppState::default();
        assert_eq!(s.focus, Focus::Sidebar);
        // Home is the landing pane: a library of a few liked songs is a poor
        // thing to open on.
        assert_eq!(s.pane, Pane::Home);
        assert!(s.playlists.is_empty());
        assert!(!s.should_quit);
    }

    #[test]
    fn focus_current_selects_and_centres_the_playing_playlist_track() {
        let playing = Track::stub("playing", "Playing");
        let mut s = AppState {
            pane: Pane::Playlists,
            focus: Focus::Sidebar,
            open_playlist: Some(PlaylistId::from("playlist")),
            tracks: vec![
                Track::stub("a", "A"),
                playing.clone(),
                Track::stub("b", "B"),
            ],
            now_playing: Some(playing),
            filter: "no match".into(),
            viewport_rows: 1,
            ..Default::default()
        };

        s.apply_input(InputAction::FocusCurrent);

        assert_eq!(s.selected, 1);
        assert_eq!(s.scroll_offset, 1);
        assert_eq!(s.focus, Focus::Main);
        assert!(s.filter.is_empty());
    }

    #[test]
    fn focus_current_uses_the_exact_queue_occurrence() {
        let duplicate = Track::stub("same", "Same");
        let mut s = AppState {
            pane: Pane::Queue,
            queue: vec![duplicate.clone(), Track::stub("x", "X"), duplicate],
            queue_current: Some(2),
            selected: 0,
            ..Default::default()
        };

        s.apply_input(InputAction::FocusCurrent);

        assert_eq!(s.selected, 2);
    }

    #[test]
    fn focus_current_does_nothing_on_a_non_track_pane() {
        let mut s = AppState {
            pane: Pane::Albums,
            tracks: vec![Track::stub("playing", "Playing")],
            now_playing: Some(Track::stub("playing", "Playing")),
            selected: 4,
            focus: Focus::Sidebar,
            ..Default::default()
        };

        s.apply_input(InputAction::FocusCurrent);

        assert_eq!(s.selected, 4);
        assert_eq!(s.focus, Focus::Sidebar);
    }

    #[test]
    fn editing_a_filter_keeps_the_same_playlist_track_selected() {
        let mut s = AppState {
            pane: Pane::Playlists,
            focus: Focus::FilterInput,
            open_playlist: Some(PlaylistId::from("playlist")),
            tracks: vec![
                Track::stub("a", "Alpha"),
                Track::stub("b", "Blue"),
                Track::stub("c", "Black"),
            ],
            filter: "B".into(),
            selected: 1,
            ..Default::default()
        };

        s.apply_input(InputAction::Backspace);

        assert_eq!(
            s.selected_track().map(|t| t.video_id),
            Some(VideoId::from("c"))
        );
    }

    #[test]
    fn editing_a_filter_keeps_the_same_queue_entry_selected() {
        let mut s = AppState {
            pane: Pane::Queue,
            focus: Focus::FilterInput,
            queue: vec![
                Track::stub("a", "Alpha"),
                Track::stub("b", "Blue"),
                Track::stub("c", "Black"),
            ],
            filter: "B".into(),
            selected: 1,
            ..Default::default()
        };

        s.apply_input(InputAction::Backspace);

        assert_eq!(s.queue_index_of_selected(), Some(2));
    }

    #[test]
    fn enter_leaves_filter_input_on_the_same_playlist_track() {
        let mut s = AppState {
            pane: Pane::Playlists,
            focus: Focus::FilterInput,
            open_playlist: Some(PlaylistId::from("playlist")),
            tracks: vec![Track::stub("a", "Alpha"), Track::stub("b", "Blue")],
            filter: "B".into(),
            ..Default::default()
        };

        s.apply_input(InputAction::Confirm);

        assert_eq!(s.focus, Focus::Main);
        assert_eq!(
            s.selected_track().map(|t| t.video_id),
            Some(VideoId::from("b"))
        );
    }

    #[test]
    fn enter_leaves_filter_input_on_the_same_queue_entry() {
        let mut s = AppState {
            pane: Pane::Queue,
            focus: Focus::FilterInput,
            queue: vec![Track::stub("a", "Alpha"), Track::stub("b", "Blue")],
            filter: "B".into(),
            ..Default::default()
        };

        s.apply_input(InputAction::Confirm);

        assert_eq!(s.focus, Focus::Main);
        assert_eq!(s.queue_index_of_selected(), Some(1));
    }

    #[test]
    fn superseded_searches_finish_without_replacing_the_current_results() {
        let mut s = AppState {
            search_query: "latest".into(),
            ..Default::default()
        };
        s.begin_load();
        s.begin_load();
        s.begin_load();
        s.apply(AppEvent::SearchResults {
            query: "latest".into(),
            tracks: vec![Track::stub("v1", "Result")],
        });
        s.apply(AppEvent::SearchResults {
            query: "old".into(),
            tracks: vec![],
        });
        s.apply(AppEvent::DownloadFailed("unrelated".into()));
        assert!(s.loading);
        assert_eq!(s.in_flight_loads, 1);
        s.apply(AppEvent::ArtistSearchResults {
            query: "older".into(),
            artists: vec![],
        });
        assert!(!s.loading);
        assert_eq!(s.search_results[0].title, "Result");
    }

    #[test]
    fn playlists_loaded_replaces_the_list_and_clears_loading() {
        let mut s = AppState {
            loading: true,
            ..Default::default()
        };
        s.apply(AppEvent::PlaylistsLoaded(vec![Playlist::stub(
            "p1", "Focus",
        )]));
        assert_eq!(s.playlists.len(), 1);
        assert!(!s.loading, "spinner must stop when data lands (FR-U4)");
    }

    #[test]
    fn an_error_event_becomes_an_error_toast() {
        let mut s = AppState::default();
        s.apply(AppEvent::Error("rate limited".into()));
        assert_eq!(s.toasts.len(), 1);
        assert_eq!(s.toasts[0].kind, ToastKind::Error);
        assert_eq!(s.toasts[0].text, "rate limited");
    }

    #[test]
    fn toasts_expire_after_four_seconds() {
        let mut s = AppState::default();
        s.push_toast(ToastKind::Info, "hi", 1000);
        s.expire_toasts(1000 + TOAST_TTL_MS - 1);
        assert_eq!(s.toasts.len(), 1);
        s.expire_toasts(1000 + TOAST_TTL_MS + 1);
        assert!(s.toasts.is_empty(), "FR-U3: toasts auto-dismiss");
    }

    #[test]
    fn selection_moves_and_clamps_at_both_ends() {
        // Pane::Songs is the pane whose rows come from `tracks`; the default
        // Playlists pane counts `playlists`, so a tracks-only fixture there
        // would leave list_len() at 0 and nothing to move through.
        let mut s = AppState {
            pane: Pane::Songs,
            tracks: vec![Track::stub("a", "A"), Track::stub("b", "B")],
            focus: Focus::Main,
            selected: 0,
            ..Default::default()
        };
        s.select_next();
        assert_eq!(s.selected, 1);
        s.select_next();
        assert_eq!(s.selected, 1, "clamps at the end");
        s.select_prev();
        s.select_prev();
        assert_eq!(s.selected, 0, "clamps at the start");
    }

    fn filtered_queue() -> AppState {
        AppState {
            pane: Pane::Queue,
            focus: Focus::Main,
            queue: vec![
                Track::stub("q0", "We Don't Talk Anymore"),
                Track::stub("q1", "blue"),
                Track::stub("q2", "Something Else"),
                Track::stub("q3", "I'm Good (Blue)"),
            ],
            filter: "blu".into(),
            ..Default::default()
        }
    }

    #[test]
    fn a_filtered_row_maps_to_its_real_queue_index() {
        // The owner's bug: "blu" leaves rows 1 and 3 on screen, so visible row 0
        // is queue 1 and visible row 1 is queue 3. Passing `selected` through
        // played queue[0] and queue[1] instead.
        let s = filtered_queue();
        assert_eq!(s.queue_index_of_row(0), Some(1));
        assert_eq!(s.queue_index_of_row(1), Some(3));
    }

    #[test]
    fn an_unfiltered_row_is_its_own_queue_index() {
        let s = AppState {
            filter: String::new(),
            ..filtered_queue()
        };
        assert_eq!(s.queue_index_of_row(2), Some(2));
    }

    #[test]
    fn a_row_past_the_end_maps_to_nothing() {
        // Better no command than one the actor would index past the queue with.
        assert_eq!(filtered_queue().queue_index_of_row(2), None);
        assert_eq!(
            AppState {
                filter: String::new(),
                ..filtered_queue()
            }
            .queue_index_of_row(9),
            None
        );
    }

    #[test]
    fn duplicate_tracks_map_by_position_not_by_id() {
        // The queue can hold the same video twice. An id lookup would send both
        // rows to the first copy.
        let s = AppState {
            queue: vec![
                Track::stub("dup", "blue"),
                Track::stub("x", "nope"),
                Track::stub("dup", "blue"),
            ],
            ..filtered_queue()
        };
        assert_eq!(s.queue_index_of_row(0), Some(0));
        assert_eq!(s.queue_index_of_row(1), Some(2));
    }

    #[test]
    fn the_queue_mapping_is_only_for_the_queue() {
        let s = AppState {
            pane: Pane::Songs,
            ..filtered_queue()
        };
        assert_eq!(s.queue_index_of_row(0), None);
    }

    #[test]
    fn clearing_the_filter_keeps_the_cursor_on_the_same_track() {
        // The other half of the report: Esc then Enter played the queue's first
        // song, because clearing the filter reset the cursor to row 0.
        let mut s = filtered_queue();
        s.selected = 1; // "I'm Good (Blue)", which is queue 3
        s.apply(AppEvent::Input(InputAction::Cancel));
        assert!(!s.is_filtering(), "Esc still clears the filter");
        assert_eq!(s.selected, 3, "the cursor follows the track it was on");
        assert_eq!(
            s.selected_track().map(|t| t.title),
            Some("I'm Good (Blue)".to_owned())
        );
    }

    #[test]
    fn clearing_a_filter_that_matched_nothing_does_not_dangle() {
        let mut s = AppState {
            filter: "zzzz".into(),
            ..filtered_queue()
        };
        s.apply(AppEvent::Input(InputAction::Cancel));
        assert!(s.selected < s.queue.len());
    }

    #[test]
    fn clearing_the_filter_keeps_the_cursor_in_a_list_pane_too() {
        // Same fix, and the same reason: the row under the cursor is what the
        // user was aiming at, whichever pane they are in.
        let mut s = AppState {
            pane: Pane::Playlists,
            focus: Focus::Main,
            playlists: vec![
                Playlist::stub("p0", "Alpha"),
                Playlist::stub("p1", "Focus mix"),
                Playlist::stub("p2", "Beta"),
            ],
            filter: "focus".into(),
            selected: 0,
            ..Default::default()
        };
        s.apply(AppEvent::Input(InputAction::Cancel));
        assert_eq!(s.selected, 1, "Focus mix is row 1 unfiltered");
    }

    #[test]
    fn switching_pane_resets_the_selection() {
        let mut s = AppState {
            tracks: vec![Track::stub("a", "A"), Track::stub("b", "B")],
            selected: 1,
            ..Default::default()
        };
        s.set_pane(Pane::Search);
        assert_eq!(s.selected, 0, "a stale index would point at the wrong row");
    }

    #[test]
    fn progress_updates_position_and_duration() {
        let mut s = AppState::default();
        s.apply(AppEvent::Player(PlayerEvent::Progress {
            position: TrackDuration::from_secs(30),
            position_ms: 30_450,
            duration: TrackDuration::from_secs(200),
        }));
        assert_eq!(s.position.as_secs(), 30);
        assert_eq!(s.position_ms, 30_450);
    }

    #[test]
    fn track_changed_updates_now_playing_and_duration_and_resets_position() {
        let mut s = AppState {
            position: TrackDuration::from_secs(45),
            duration: TrackDuration::from_secs(148),
            ..Default::default()
        };
        let mut track = Track::stub("v1", "Don't Copy My Flow");
        track.duration = TrackDuration::from_secs(173);

        s.apply(AppEvent::Player(PlayerEvent::TrackChanged(Some(track))));
        assert_eq!(s.position.as_secs(), 0);
        assert_eq!(s.duration.as_secs(), 173);
        assert_eq!(
            s.now_playing.as_ref().map(|t| t.title.as_str()),
            Some("Don't Copy My Flow")
        );
    }

    #[test]
    fn quit_action_sets_the_quit_flag() {
        let mut s = AppState::default();
        s.apply(AppEvent::Input(InputAction::Quit));
        assert!(s.should_quit);
    }

    #[test]
    fn typing_in_the_search_field_builds_the_query() {
        let mut s = AppState {
            pane: Pane::Search,
            focus: Focus::SearchInput,
            ..Default::default()
        };
        for c in "boa".chars() {
            s.apply(AppEvent::Input(InputAction::Char(c)));
        }
        assert_eq!(s.search_query, "boa");
    }

    #[test]
    fn backspace_deletes_the_last_character_of_the_query() {
        let mut s = AppState {
            pane: Pane::Search,
            focus: Focus::SearchInput,
            search_query: "boa".into(),
            // The field has a caret now, so a test that types must place it.
            search_cursor: 3,
            ..Default::default()
        };
        s.apply(AppEvent::Input(InputAction::Backspace));
        assert_eq!(s.search_query, "bo");
    }

    #[test]
    fn backspace_on_an_empty_query_is_harmless() {
        let mut s = AppState {
            pane: Pane::Search,
            focus: Focus::SearchInput,
            ..Default::default()
        };
        s.apply(AppEvent::Input(InputAction::Backspace));
        assert_eq!(s.search_query, "");
    }

    #[test]
    fn backspace_removes_a_whole_multibyte_character() {
        // Truncating by one *byte* would leave invalid UTF-8 and panic.
        let mut s = AppState {
            pane: Pane::Search,
            focus: Focus::SearchInput,
            search_query: "日本".into(),
            search_cursor: "日本".len(),
            ..Default::default()
        };
        s.apply(AppEvent::Input(InputAction::Backspace));
        assert_eq!(s.search_query, "日");
    }

    #[test]
    fn escape_leaves_the_search_field_without_clearing_the_results() {
        let mut s = AppState {
            pane: Pane::Search,
            focus: Focus::SearchInput,
            search_query: "boards".into(),
            search_results: vec![Track::stub("v1", "Roygbiv")],
            ..Default::default()
        };
        s.apply(AppEvent::Input(InputAction::Cancel));
        assert_eq!(s.focus, Focus::Main, "Esc returns to the results list");
        assert_eq!(s.search_results.len(), 1, "results must survive");
    }

    #[test]
    fn typing_outside_the_search_field_does_not_edit_the_query() {
        let mut s = AppState {
            pane: Pane::Songs,
            focus: Focus::Main,
            ..Default::default()
        };
        s.apply(AppEvent::Input(InputAction::Char('j')));
        assert_eq!(s.search_query, "");
    }

    #[test]
    fn a_prompt_modal_makes_the_keymap_treat_letters_as_text() {
        // The bug: `keymap.resolve` was given `state.focus`, which is still
        // Sidebar/Main while a modal is open, so `q` resolved to Quit and
        // Char(c) was never produced. Typing a playlist name was impossible.
        let s = AppState {
            modal: Some(Modal::Prompt {
                title: "Name".into(),
                value: String::new(),
                action: PromptAction::CreatePlaylist,
            }),
            ..Default::default()
        };
        assert_eq!(s.input_focus(), Focus::SearchInput);
    }

    #[test]
    fn a_confirm_modal_makes_y_and_n_literal_answers() {
        // With command focus `y` resolved to nothing and `n` to NextTrack, so a
        // delete could be neither accepted nor declined.
        let s = AppState {
            modal: Some(Modal::Confirm {
                text: "sure?".into(),
                action: ConfirmAction::DeletePlaylist("p1".into()),
            }),
            ..Default::default()
        };
        assert_eq!(s.input_focus(), Focus::SearchInput);
    }

    #[test]
    fn the_picker_keeps_command_focus_so_navigation_still_resolves() {
        let s = AppState {
            modal: Some(Modal::PickPlaylist {
                targets: vec![],
                choices: vec![],
                selected: 0,
            }),
            focus: Focus::Main,
            ..Default::default()
        };
        assert_eq!(s.input_focus(), Focus::Main);
    }

    #[test]
    fn without_a_modal_input_focus_is_just_the_focus() {
        let s = AppState {
            focus: Focus::Main,
            ..Default::default()
        };
        assert_eq!(s.input_focus(), Focus::Main);
    }

    #[test]
    fn a_modal_swallows_navigation_so_it_cannot_move_the_list_behind_it() {
        let mut s = AppState {
            tracks: vec![Track::stub("a", "A"), Track::stub("b", "B")],
            modal: Some(Modal::Confirm {
                text: "sure?".into(),
                action: ConfirmAction::DeletePlaylist("p1".into()),
            }),
            ..Default::default()
        };
        s.apply(AppEvent::Input(InputAction::Down));
        assert_eq!(s.selected, 0, "modal must capture input");
    }

    #[test]
    fn left_closes_an_open_playlist_like_going_up_a_folder() {
        let mut s = AppState {
            pane: Pane::Playlists,
            playlists: vec![Playlist::stub("p1", "Focus")],
            open_playlist: Some("p1".into()),
            tracks: vec![Track::stub("v1", "A")],
            focus: Focus::Main,
            selected: 3,
            ..Default::default()
        };
        s.apply_input(InputAction::Left);
        assert!(s.open_playlist.is_none(), "the playlist should be closed");
        assert!(
            s.tracks.is_empty(),
            "its tracks are no longer what the pane shows"
        );
        assert_eq!(
            s.selected, 0,
            "selection returns to the opened playlist's row"
        );
        assert_eq!(s.focus, Focus::Main, "closing keeps focus on the list");
    }

    #[test]
    fn closing_a_playlist_returns_the_cursor_to_the_opened_row() {
        let mut s = AppState {
            pane: Pane::Playlists,
            focus: Focus::Main,
            playlists: vec![
                Playlist::stub("p0", "Alpha"),
                Playlist::stub("p1", "Focus"),
                Playlist::stub("p2", "Beta"),
            ],
            selected: 1,
            scroll_offset: 4,
            ..Default::default()
        };

        s.apply(AppEvent::PlaylistTracksLoaded {
            id: PlaylistId::from("p1"),
            tracks: vec![Track::stub("v1", "A")],
        });
        assert_eq!(s.open_playlist, Some(PlaylistId::from("p1")));
        assert_eq!(s.selected, 0, "opening starts on the first track");

        assert!(s.close_open_playlist());

        assert_eq!(s.selected, 1, "the cursor returns to the opened playlist");
        assert_eq!(
            s.selected_playlist().map(|p| p.id),
            Some(PlaylistId::from("p1"))
        );
        assert_eq!(s.scroll_offset, 0, "the renderer reveals the selected row");
    }

    #[test]
    fn closing_a_playlist_maps_its_id_through_the_active_filter() {
        let mut s = AppState {
            pane: Pane::Playlists,
            focus: Focus::Main,
            playlists: vec![
                Playlist::stub("p0", "Alpha"),
                Playlist::stub("p1", "Honey"),
                Playlist::stub("p2", "Focus"),
            ],
            filter: "o".into(),
            selected: 1,
            ..Default::default()
        };

        s.apply(AppEvent::PlaylistTracksLoaded {
            id: PlaylistId::from("p2"),
            tracks: vec![Track::stub("v1", "A")],
        });

        assert!(s.close_open_playlist());

        assert_eq!(
            s.selected, 1,
            "Honey is visible row 0, so Focus is visible row 1"
        );
        assert_eq!(
            s.selected_playlist().map(|p| p.id),
            Some(PlaylistId::from("p2"))
        );
    }

    #[test]
    fn closing_a_playlist_that_left_the_list_falls_back_to_the_top() {
        let mut s = AppState {
            pane: Pane::Playlists,
            focus: Focus::Main,
            playlists: vec![Playlist::stub("p0", "Alpha"), Playlist::stub("p1", "Beta")],
            selected: 1,
            scroll_offset: 3,
            ..Default::default()
        };

        s.apply(AppEvent::PlaylistTracksLoaded {
            id: PlaylistId::from("gone"),
            tracks: vec![Track::stub("v1", "A")],
        });

        assert!(s.close_open_playlist());

        assert_eq!(s.selected, 0, "a stale id must not leave a dangling row");
    }

    #[test]
    fn left_with_nothing_open_falls_back_to_focusing_the_sidebar() {
        let mut s = AppState {
            pane: Pane::Playlists,
            focus: Focus::Main,
            ..Default::default()
        };
        s.apply_input(InputAction::Left);
        assert_eq!(s.focus, Focus::Sidebar);
    }

    #[test]
    fn left_in_a_pane_with_no_hierarchy_just_focuses_the_sidebar() {
        // Songs has nothing to go "back" to, so h must not eat the keypress.
        let mut s = AppState {
            pane: Pane::Songs,
            tracks: vec![Track::stub("v1", "A")],
            focus: Focus::Main,
            ..Default::default()
        };
        s.apply_input(InputAction::Left);
        assert_eq!(s.focus, Focus::Sidebar);
        assert_eq!(s.tracks.len(), 1, "Songs tracks are not a playlist view");
    }

    #[test]
    fn right_from_the_sidebar_moves_into_the_list() {
        let mut s = AppState {
            focus: Focus::Sidebar,
            ..Default::default()
        };
        s.apply_input(InputAction::Right);
        assert_eq!(s.focus, Focus::Main);
    }

    #[test]
    fn startup_focus_rule_lands_non_guest_playlist_in_list() {
        let mut s = AppState {
            pane: Pane::Playlists,
            guest: false,
            playlists: vec![Playlist {
                ..Playlist::stub("p1", "My Playlist")
            }],
            selected: 0,
            ..Default::default()
        };
        s.focus_list();
        assert_eq!(
            s.focus,
            Focus::Main,
            "non-guest start pane lands in the list"
        );
    }

    #[test]
    fn startup_focus_rule_lands_search_in_input() {
        let mut s = AppState {
            pane: Pane::Search,
            guest: false,
            ..Default::default()
        };
        s.focus_list();
        assert_eq!(
            s.focus,
            Focus::SearchInput,
            "search start pane lands in the query field"
        );
    }

    #[test]
    fn a_number_key_selects_its_source_and_switches_pane() {
        // 1-7 match the sidebar order top to bottom.
        let mut s = AppState::default();
        s.apply_input(InputAction::GoTo(4));
        assert_eq!(s.pane, Pane::Albums);
        assert_eq!(s.sidebar_selected, 3, "the sidebar highlight follows");
        assert_eq!(s.focus, Focus::Main, "a source jump lands in the list");
    }

    #[test]
    fn number_keys_cover_every_source_in_sidebar_order() {
        for (n, want) in [
            (1, Pane::Home),
            (2, Pane::Playlists),
            (3, Pane::Songs),
            (4, Pane::Albums),
            (5, Pane::Artists),
            (6, Pane::Search),
            (7, Pane::Queue),
        ] {
            let mut s = AppState::default();
            s.apply_input(InputAction::GoTo(n));
            assert_eq!(s.pane, want, "{n} should select {want:?}");
        }
    }

    #[test]
    fn an_out_of_range_number_is_ignored_rather_than_clamped() {
        // Clamping would make 9 mean "Queue", which the user did not ask for.
        let mut s = AppState {
            pane: Pane::Songs,
            ..Default::default()
        };
        s.apply_input(InputAction::GoTo(9));
        assert_eq!(s.pane, Pane::Songs);
        s.apply_input(InputAction::GoTo(0));
        assert_eq!(s.pane, Pane::Songs);
    }

    #[test]
    fn jumping_to_search_focuses_the_input_so_typing_works() {
        // Otherwise `6` lands you in a search pane where letters scroll.
        let mut s = AppState::default();
        s.apply_input(InputAction::GoTo(6));
        assert_eq!(s.pane, Pane::Search);
        assert_eq!(s.focus, Focus::SearchInput);
    }

    #[test]
    fn opening_a_playlist_then_going_back_leaves_the_list_navigable() {
        let mut s = AppState {
            pane: Pane::Playlists,
            playlists: vec![Playlist::stub("p1", "A"), Playlist::stub("p2", "B")],
            open_playlist: Some("p1".into()),
            tracks: vec![Track::stub("v1", "T")],
            ..Default::default()
        };
        s.apply_input(InputAction::Left);
        s.apply_input(InputAction::Down);
        assert_eq!(s.selected, 1, "list_len must count playlists again");
        assert!(s.selected_playlist().is_some());
    }

    /// A songs pane with `n` rows, focused on the list.
    fn songs(n: usize) -> AppState {
        AppState {
            pane: Pane::Songs,
            focus: Focus::Main,
            tracks: (0..n)
                .map(|i| Track::stub(&format!("v{i}"), &format!("Track {i}")))
                .collect(),
            ..Default::default()
        }
    }

    fn marked_ids(s: &AppState) -> Vec<String> {
        let mut v: Vec<String> = s.marked.iter().map(|i| i.0.clone()).collect();
        v.sort();
        v
    }

    #[test]
    fn visual_mode_marks_the_anchor_row_as_soon_as_it_opens() {
        // Otherwise `V` then `A` on a single row would add nothing.
        let mut s = songs(5);
        s.selected = 2;
        s.apply(AppEvent::Input(InputAction::ToggleVisual));
        assert_eq!(s.visual_anchor, Some(2));
        assert_eq!(marked_ids(&s), vec!["v2"]);
    }

    #[test]
    fn moving_down_in_visual_mode_extends_the_range() {
        let mut s = songs(5);
        s.selected = 1;
        s.apply(AppEvent::Input(InputAction::ToggleVisual));
        s.apply(AppEvent::Input(InputAction::Down));
        s.apply(AppEvent::Input(InputAction::Down));
        assert_eq!(marked_ids(&s), vec!["v1", "v2", "v3"]);
    }

    #[test]
    fn moving_up_from_the_anchor_extends_backwards() {
        // The range is anchor..=cursor in either direction, like vim.
        let mut s = songs(5);
        s.selected = 3;
        s.apply(AppEvent::Input(InputAction::ToggleVisual));
        s.apply(AppEvent::Input(InputAction::Up));
        s.apply(AppEvent::Input(InputAction::Up));
        assert_eq!(marked_ids(&s), vec!["v1", "v2", "v3"]);
    }

    #[test]
    fn shrinking_the_range_unmarks_the_rows_left_behind() {
        // Overshooting and coming back must not leave stale marks.
        let mut s = songs(6);
        s.selected = 0;
        s.apply(AppEvent::Input(InputAction::ToggleVisual));
        for _ in 0..4 {
            s.apply(AppEvent::Input(InputAction::Down));
        }
        assert_eq!(marked_ids(&s).len(), 5);
        for _ in 0..3 {
            s.apply(AppEvent::Input(InputAction::Up));
        }
        assert_eq!(marked_ids(&s), vec!["v0", "v1"]);
    }

    #[test]
    fn crossing_back_over_the_anchor_flips_the_range() {
        let mut s = songs(6);
        s.selected = 3;
        s.apply(AppEvent::Input(InputAction::ToggleVisual));
        s.apply(AppEvent::Input(InputAction::Down)); // 3..=4
        s.apply(AppEvent::Input(InputAction::Up));
        s.apply(AppEvent::Input(InputAction::Up)); // 2..=3
        assert_eq!(marked_ids(&s), vec!["v2", "v3"]);
    }

    #[test]
    fn a_second_v_leaves_visual_mode_but_keeps_the_marks() {
        // The marks are the point of the selection — `A` comes next.
        let mut s = songs(5);
        s.apply(AppEvent::Input(InputAction::ToggleVisual));
        s.apply(AppEvent::Input(InputAction::Down));
        s.apply(AppEvent::Input(InputAction::ToggleVisual));
        assert_eq!(s.visual_anchor, None, "visual mode must end");
        assert_eq!(marked_ids(&s), vec!["v0", "v1"], "marks survive");
    }

    #[test]
    fn escape_cancels_visual_mode_and_restores_the_previous_marks() {
        // Esc is "undo this selection", so a hand-marked row from before must
        // come back and the range's own rows must go.
        let mut s = songs(6);
        s.selected = 5;
        s.toggle_mark(); // hand-marked v5, before visual mode
        s.selected = 0;
        s.apply(AppEvent::Input(InputAction::ToggleVisual));
        s.apply(AppEvent::Input(InputAction::Down));
        assert_eq!(marked_ids(&s), vec!["v0", "v1", "v5"]);
        s.apply(AppEvent::Input(InputAction::Cancel));
        assert_eq!(s.visual_anchor, None);
        assert_eq!(marked_ids(&s), vec!["v5"], "only the old mark remains");
    }

    #[test]
    fn escape_clears_hand_marked_tracks_outside_visual_mode() {
        let mut s = songs(6);
        s.selected = 1;
        s.toggle_mark();
        s.selected = 3;
        s.toggle_mark();
        assert_eq!(marked_ids(&s), vec!["v1", "v3"]);
        s.apply(AppEvent::Input(InputAction::Cancel));
        assert!(s.marked.is_empty(), "escape must deselect marked songs");
    }

    #[test]
    fn escape_clears_marked_tracks_in_queue_pane() {
        let mut s = AppState {
            pane: Pane::Queue,
            queue: (0..5)
                .map(|i| ytm_core::Track::stub(&format!("q{i}"), "Q"))
                .collect(),
            ..Default::default()
        };
        s.selected = 0;
        s.toggle_mark();
        s.selected = 2;
        s.toggle_mark();
        assert_eq!(s.marked.len(), 2);
        s.apply(AppEvent::Input(InputAction::Cancel));
        assert!(
            s.marked.is_empty(),
            "escape in queue deselects marked songs"
        );
    }

    #[test]
    fn a_range_selection_adds_to_marks_made_by_hand() {
        // FR-C4 multi-select: `v` on scattered rows then `V` over a run must
        // give the union, not one or the other.
        let mut s = songs(8);
        s.selected = 7;
        s.toggle_mark();
        s.selected = 1;
        s.apply(AppEvent::Input(InputAction::ToggleVisual));
        s.apply(AppEvent::Input(InputAction::Down));
        assert_eq!(marked_ids(&s), vec!["v1", "v2", "v7"]);
    }

    #[test]
    fn home_and_end_extend_the_range_too() {
        // Any movement while visual is on redraws the range, not just j/k.
        let mut s = songs(5);
        s.selected = 2;
        s.apply(AppEvent::Input(InputAction::ToggleVisual));
        s.apply(AppEvent::Input(InputAction::End));
        assert_eq!(marked_ids(&s), vec!["v2", "v3", "v4"]);
        s.apply(AppEvent::Input(InputAction::Home));
        assert_eq!(marked_ids(&s), vec!["v0", "v1", "v2"]);
    }

    #[test]
    fn changing_pane_leaves_visual_mode() {
        // The anchor indexes the old list; keeping it would mark by coincidence.
        let mut s = songs(5);
        s.apply(AppEvent::Input(InputAction::ToggleVisual));
        s.set_pane(Pane::Albums);
        assert_eq!(s.visual_anchor, None);
        assert!(s.marked.is_empty());
    }

    #[test]
    fn leaving_an_open_playlist_leaves_visual_mode() {
        let mut s = songs(5);
        s.pane = Pane::Playlists;
        s.open_playlist = Some(PlaylistId::from("p1"));
        s.apply(AppEvent::Input(InputAction::ToggleVisual));
        assert!(s.close_open_playlist());
        assert_eq!(s.visual_anchor, None);
        assert!(s.marked.is_empty());
    }

    #[test]
    fn visual_mode_on_an_empty_list_does_nothing() {
        let mut s = AppState {
            pane: Pane::Songs,
            focus: Focus::Main,
            ..Default::default()
        };
        s.apply(AppEvent::Input(InputAction::ToggleVisual));
        assert_eq!(s.visual_anchor, None, "no row to anchor to");
        assert!(s.marked.is_empty());
    }

    #[test]
    fn visual_mode_works_in_the_queue_pane() {
        // The queue reads its rows from a different vec, so the range has to
        // follow `selected_track`, not `tracks`.
        let mut s = AppState {
            pane: Pane::Queue,
            focus: Focus::Main,
            queue: (0..4).map(|i| Track::stub(&format!("q{i}"), "T")).collect(),
            ..Default::default()
        };
        s.apply(AppEvent::Input(InputAction::ToggleVisual));
        s.apply(AppEvent::Input(InputAction::Down));
        assert_eq!(marked_ids(&s), vec!["q0", "q1"]);
    }

    #[test]
    fn a_range_over_the_whole_list_marks_every_row() {
        let mut s = songs(4);
        s.apply(AppEvent::Input(InputAction::ToggleVisual));
        s.apply(AppEvent::Input(InputAction::End));
        assert_eq!(marked_ids(&s), vec!["v0", "v1", "v2", "v3"]);
    }

    #[test]
    fn visual_selection_on_home_marks_tracks_in_range() {
        let mut s = AppState {
            pane: Pane::Home,
            home_rows: vec![
                HomeRow::Heading("Listen again".into()),
                HomeRow::Item(HomeItem {
                    title: "Playlist 1".into(),
                    subtitle: "PL".into(),
                    target: HomeTarget::Playlist(PlaylistId::from("p1")),
                    thumbnail_url: None,
                }),
                HomeRow::Item(HomeItem {
                    title: "Song 1".into(),
                    subtitle: "Artist 1".into(),
                    target: HomeTarget::Track(VideoId::from("v1")),
                    thumbnail_url: None,
                }),
                HomeRow::Item(HomeItem {
                    title: "Song 2".into(),
                    subtitle: "Artist 2".into(),
                    target: HomeTarget::Track(VideoId::from("v2")),
                    thumbnail_url: None,
                }),
            ],
            selected: 2, // cursor on Song 1 (row 2)
            ..Default::default()
        };
        s.toggle_visual();
        s.selected = 3; // move down to Song 2 (row 3)
        s.refresh_visual_marks();
        assert!(
            s.marked.contains(&VideoId::from("v1")),
            "Song 1 should be marked"
        );
        assert!(
            s.marked.contains(&VideoId::from("v2")),
            "Song 2 should be marked"
        );
        assert_eq!(s.marked.len(), 2);
    }

    #[test]
    fn marking_a_playlist_row_does_not_mark_a_stale_track() {
        let mut s = songs(3);
        // Visit the songs pane, then switch to the playlist list. `tracks` still
        // holds the song rows, but the pane now shows playlists.
        s.set_pane(Pane::Playlists);
        s.playlists = vec![Playlist::stub("p1", "Focus"), Playlist::stub("p2", "Chill")];
        assert!(s.open_playlist.is_none(), "showing the playlist list");
        s.toggle_mark();
        assert!(
            s.marked.is_empty(),
            "a playlist row is not a track; marked {:?}",
            marked_ids(&s)
        );
    }

    #[test]
    fn the_albums_pane_reports_no_selected_track() {
        // `selected_track` falls through to `tracks` for every pane it does not
        // name, so a pane showing albums reports a song that is not on screen.
        let mut s = songs(3);
        s.set_pane(Pane::Albums);
        s.albums = vec![Album {
            id: AlbumId::from("a1"),
            title: "Geogaddi".into(),
            artists: vec![],
            year: None,
            thumbnail_url: None,
        }];
        assert!(
            s.selected_track().is_none(),
            "an album row is not a track, got {:?}",
            s.selected_track().map(|t| t.title.clone())
        );
    }

    #[test]
    fn the_playlist_list_reports_no_selected_track() {
        let mut s = songs(3);
        s.set_pane(Pane::Playlists);
        s.playlists = vec![Playlist::stub("p1", "Focus")];
        assert!(
            s.selected_track().is_none(),
            "a playlist row is not a track"
        );
    }

    /// A search pane with the field focused and `q` already typed.
    fn searching(q: &str) -> AppState {
        AppState {
            pane: Pane::Search,
            focus: Focus::SearchInput,
            search_query: q.to_owned(),
            search_cursor: q.len(),
            ..Default::default()
        }
    }

    fn press(s: &mut AppState, a: InputAction) {
        s.apply(AppEvent::Input(a));
    }

    #[test]
    fn ctrl_w_deletes_the_word_before_the_cursor() {
        let mut s = searching("boards of canada");
        press(&mut s, InputAction::DeleteWordBack);
        assert_eq!(s.search_query, "boards of ");
        assert_eq!(s.search_cursor, s.search_query.len());
    }

    #[test]
    fn ctrl_w_deletes_only_up_to_the_cursor() {
        // With the caret mid-line the tail must survive.
        let mut s = searching("boards of canada");
        s.search_cursor = "boards of".len();
        press(&mut s, InputAction::DeleteWordBack);
        assert_eq!(s.search_query, "boards  canada");
        assert_eq!(s.search_cursor, "boards ".len());
    }

    #[test]
    fn ctrl_w_on_an_empty_field_is_harmless() {
        let mut s = searching("");
        press(&mut s, InputAction::DeleteWordBack);
        assert_eq!(s.search_query, "");
        assert_eq!(s.search_cursor, 0);
    }

    #[test]
    fn ctrl_w_repeated_clears_the_line_word_by_word() {
        let mut s = searching("one two three");
        press(&mut s, InputAction::DeleteWordBack);
        assert_eq!(s.search_query, "one two ");
        press(&mut s, InputAction::DeleteWordBack);
        assert_eq!(s.search_query, "one ");
        press(&mut s, InputAction::DeleteWordBack);
        assert_eq!(s.search_query, "");
        press(&mut s, InputAction::DeleteWordBack);
        assert_eq!(s.search_query, "", "still nothing to delete");
    }

    #[test]
    fn ctrl_arrows_move_the_cursor_a_word_at_a_time() {
        let mut s = searching("boards of canada");
        press(&mut s, InputAction::WordLeft);
        assert_eq!(s.search_cursor, "boards of ".len());
        press(&mut s, InputAction::WordLeft);
        assert_eq!(s.search_cursor, "boards ".len());
        press(&mut s, InputAction::WordRight);
        assert_eq!(s.search_cursor, "boards of ".len());
    }

    #[test]
    fn word_motion_clamps_at_both_ends() {
        let mut s = searching("boards");
        s.search_cursor = 0;
        press(&mut s, InputAction::WordLeft);
        assert_eq!(s.search_cursor, 0);
        press(&mut s, InputAction::WordRight);
        press(&mut s, InputAction::WordRight);
        assert_eq!(s.search_cursor, "boards".len());
    }

    #[test]
    fn typing_inserts_at_the_cursor_not_the_end() {
        let mut s = searching("boards canada");
        s.search_cursor = "boards ".len();
        press(&mut s, InputAction::Char('o'));
        press(&mut s, InputAction::Char('f'));
        press(&mut s, InputAction::Char(' '));
        assert_eq!(s.search_query, "boards of canada");
        assert_eq!(s.search_cursor, "boards of ".len());
    }

    #[test]
    fn backspace_deletes_at_the_cursor_not_the_end() {
        let mut s = searching("boardss of");
        s.search_cursor = "boardss".len();
        press(&mut s, InputAction::Backspace);
        assert_eq!(s.search_query, "boards of");
        assert_eq!(s.search_cursor, "boards".len());
    }

    #[test]
    fn backspace_removes_a_whole_multibyte_character_at_the_cursor() {
        // Byte-slicing a codepoint would panic and take the terminal with it.
        let mut s = searching("日本語");
        press(&mut s, InputAction::Backspace);
        assert_eq!(s.search_query, "日本");
        assert!(s.search_query.is_char_boundary(s.search_cursor));
    }

    #[test]
    fn left_and_right_move_by_character_inside_the_field() {
        let mut s = searching("abc");
        press(&mut s, InputAction::CharLeft);
        assert_eq!(s.search_cursor, 2);
        press(&mut s, InputAction::CharRight);
        assert_eq!(s.search_cursor, 3);
    }

    #[test]
    fn character_motion_steps_over_a_whole_multibyte_character() {
        let mut s = searching("日本");
        press(&mut s, InputAction::CharLeft);
        assert!(s.search_query.is_char_boundary(s.search_cursor));
        assert_eq!(s.search_cursor, "日".len());
    }

    #[test]
    fn ctrl_a_and_ctrl_e_jump_to_the_ends_of_the_line() {
        let mut s = searching("boards of canada");
        press(&mut s, InputAction::LineStart);
        assert_eq!(s.search_cursor, 0);
        press(&mut s, InputAction::LineEnd);
        assert_eq!(s.search_cursor, s.search_query.len());
    }

    #[test]
    fn a_fresh_query_puts_the_cursor_at_the_end() {
        // Reopening the pane and typing must not insert at offset 0.
        let mut s = AppState::default();
        s.apply(AppEvent::Input(InputAction::OpenSearch));
        press(&mut s, InputAction::Char('b'));
        press(&mut s, InputAction::Char('o'));
        assert_eq!(s.search_query, "bo");
        assert_eq!(s.search_cursor, 2);
    }

    #[test]
    fn typing_and_editing_a_query_with_real_key_presses() {
        // The full path: crossterm KeyEvent -> keymap -> reducer -> the text.
        // Every earlier test stopped at one of those seams, which is how the
        // chords shipped unreachable.
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let km = crate::keymap::KeyMap::default();
        let mut s = AppState::default();

        let send = |s: &mut AppState, code: KeyCode, ctrl: bool| {
            let m = if ctrl {
                KeyModifiers::CONTROL
            } else {
                KeyModifiers::NONE
            };
            if let Some(a) = km.resolve(KeyEvent::new(code, m), s.input_focus()) {
                s.apply(AppEvent::Input(a));
            }
        };

        // `S` opens the search pane, then type a query. (`/` filters the list
        // in place now, at the owner's request.)
        send(&mut s, KeyCode::Char('S'), false);
        assert_eq!(s.focus, Focus::SearchInput);
        for c in "boards of canada".chars() {
            send(&mut s, KeyCode::Char(c), false);
        }
        assert_eq!(s.search_query, "boards of canada");

        // Ctrl+W drops the last word.
        send(&mut s, KeyCode::Char('w'), true);
        assert_eq!(s.search_query, "boards of ");

        // Ctrl+Left twice, then type at the caret.
        send(&mut s, KeyCode::Left, true);
        send(&mut s, KeyCode::Left, true);
        assert_eq!(s.search_cursor, 0);
        for c in "the ".chars() {
            send(&mut s, KeyCode::Char(c), false);
        }
        assert_eq!(s.search_query, "the boards of ");

        // Ctrl+E to the end, Ctrl+A back to the start.
        send(&mut s, KeyCode::Char('e'), true);
        assert_eq!(s.search_cursor, s.search_query.len());
        send(&mut s, KeyCode::Char('a'), true);
        assert_eq!(s.search_cursor, 0);
    }

    #[test]
    fn ctrl_w_deletes_a_word_in_a_playlist_name_prompt() {
        // Prompts accept Ctrl+W but have no caret for motion commands.
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let km = crate::keymap::KeyMap::default();
        let mut s = AppState {
            modal: Some(Modal::Prompt {
                title: "New playlist".into(),
                value: String::new(),
                action: PromptAction::CreatePlaylist,
            }),
            ..Default::default()
        };
        let send = |s: &mut AppState, code: KeyCode, ctrl: bool| {
            let m = if ctrl {
                KeyModifiers::CONTROL
            } else {
                KeyModifiers::NONE
            };
            if let Some(a) = km.resolve(KeyEvent::new(code, m), s.input_focus()) {
                s.apply(AppEvent::Input(a));
            }
        };
        for c in "late night".chars() {
            send(&mut s, KeyCode::Char(c), false);
        }
        send(&mut s, KeyCode::Char('w'), true);
        match &s.modal {
            Some(Modal::Prompt { value, .. }) => {
                assert_eq!(value, "late ", "Ctrl+W must edit a prompt as well")
            }
            other => panic!("expected the prompt to survive, got {other:?}"),
        }
    }

    /// Rows for a Home pane: one shelf heading, then cards.
    fn home_state() -> AppState {
        let mut s = AppState {
            pane: Pane::Home,
            focus: Focus::Main,
            viewport_rows: 10,
            ..Default::default()
        };
        s.set_home_shelves(vec![
            HomeShelf {
                title: "Quick picks".into(),
                items: vec![
                    HomeItem {
                        title: "One".into(),
                        subtitle: "Artist".into(),
                        target: HomeTarget::Track(VideoId::from("v1")),
                        thumbnail_url: None,
                    },
                    HomeItem {
                        title: "Two".into(),
                        subtitle: "Artist".into(),
                        target: HomeTarget::Track(VideoId::from("v2")),
                        thumbnail_url: None,
                    },
                ],
            },
            HomeShelf {
                title: "Albums for you".into(),
                items: vec![HomeItem {
                    title: "An album".into(),
                    subtitle: "Someone".into(),
                    target: HomeTarget::Album(AlbumId::from("MPREb_1")),
                    thumbnail_url: None,
                }],
            },
        ]);
        s
    }

    #[test]
    fn the_home_pane_starts_on_a_card_not_a_heading() {
        // Row 0 is "Quick picks". Landing there would make Enter do nothing,
        // which reads as a broken key rather than as an unselectable row.
        let s = home_state();
        assert_eq!(s.selected, 1);
        assert!(s.selected_home_item().is_some());
    }

    #[test]
    fn moving_through_the_home_pane_steps_over_headings() {
        let mut s = home_state();
        // rows: 0 heading, 1 One, 2 Two, 3 heading, 4 An album
        s.apply_input(InputAction::Down);
        assert_eq!(s.selected, 2);
        // The next row is a heading, so the cursor must land past it.
        s.apply_input(InputAction::Down);
        assert_eq!(s.selected, 4, "a heading must not hold the cursor");
        assert!(s.selected_home_item().is_some());
    }

    #[test]
    fn going_back_up_also_steps_over_a_heading() {
        let mut s = home_state();
        s.selected = 4;
        s.apply_input(InputAction::Up);
        assert_eq!(s.selected, 2, "row 3 is a heading");
    }

    #[test]
    fn home_key_lands_on_first_selectable_row() {
        let mut s = home_state();
        s.selected = 3;
        s.apply_input(InputAction::Home);
        // Row 0 is a heading; the cursor must not park there.
        assert_eq!(s.selected, 1, "home key must land on the first card");
        assert!(s.selected_home_item().is_some());
    }

    #[test]
    fn end_key_lands_on_last_selectable_row() {
        let mut s = home_state();
        // Trailing heading so the final row is not selectable.
        s.home_rows.push(HomeRow::Heading("Trailing".into()));
        s.apply_input(InputAction::End);
        assert_eq!(s.selected, 4, "end key must land on the last card");
        assert!(s.selected_home_item().is_some());
    }

    #[test]
    fn a_home_track_row_is_playable_but_an_album_row_is_not() {
        // One carousel mixes kinds, so this is per row, not per pane. Enter on
        // the album row must not play whatever track was last in view.
        let mut s = home_state();
        s.selected = 1;
        assert_eq!(
            s.selected_track().map(|t| t.video_id),
            Some(VideoId::from("v1"))
        );
        s.selected = 4;
        assert_eq!(s.selected_track(), None, "an album row is not a track");
    }

    #[test]
    fn the_filter_narrows_the_rows_on_screen() {
        let mut s = AppState {
            pane: Pane::Songs,
            focus: Focus::Main,
            tracks: vec![
                Track::stub("v1", "Blue Monday"),
                Track::stub("v2", "Ceremony"),
                Track::stub("v3", "Blue Jeans"),
            ],
            ..Default::default()
        };
        s.apply_input(InputAction::OpenFilter);
        assert_eq!(s.focus, Focus::FilterInput);
        for c in "blue".chars() {
            s.apply_input(InputAction::Char(c));
        }
        assert_eq!(s.list_len(), 2, "only the two Blue rows survive");
        // And what Enter acts on must be a row that is actually on screen.
        assert_eq!(
            s.selected_track().map(|t| t.title),
            Some("Blue Monday".to_owned())
        );
    }

    #[test]
    fn escaping_the_filter_field_keeps_the_filter_and_a_second_esc_clears_it() {
        // One Esc leaves filter input; a second clears the filter.
        let mut s = AppState {
            pane: Pane::Songs,
            focus: Focus::Main,
            tracks: vec![Track::stub("v1", "Keep"), Track::stub("v2", "Drop")],
            ..Default::default()
        };
        s.apply_input(InputAction::OpenFilter);
        s.apply_input(InputAction::Char('k'));
        assert_eq!(s.list_len(), 1);

        s.apply_input(InputAction::Cancel);
        assert_eq!(s.focus, Focus::Main, "the field is left");
        assert!(s.is_filtering(), "but the filter survives");
        assert_eq!(s.list_len(), 1);
        // The row under the cursor is one the user filtered for, so `a` acts on
        // it — that is the whole point of not clearing here.
        assert_eq!(s.selected_track().map(|t| t.title), Some("Keep".to_owned()));

        s.apply_input(InputAction::Cancel);
        assert!(!s.is_filtering(), "a second Esc clears it");
        assert_eq!(s.list_len(), 2);
    }

    #[test]
    fn the_filter_row_is_visible_while_a_filter_is_narrowing_rows() {
        // Otherwise a filtered list just looks like a short list, with nothing
        // to say why rows are missing. The owner reported this as "the filter
        // text not show".
        let mut s = AppState {
            pane: Pane::Songs,
            focus: Focus::Main,
            tracks: vec![Track::stub("v1", "Keep"), Track::stub("v2", "Drop")],
            ..Default::default()
        };
        assert!(!s.filter_row_visible(), "nothing to show yet");
        s.apply_input(InputAction::OpenFilter);
        assert!(s.filter_row_visible(), "visible while typing");
        s.apply_input(InputAction::Char('k'));
        s.apply_input(InputAction::Cancel);
        assert!(
            s.filter_row_visible(),
            "still visible once the field is left, because rows are still hidden"
        );
        s.apply_input(InputAction::Cancel);
        assert!(!s.filter_row_visible(), "gone once the filter is cleared");
    }

    #[test]
    fn empty_messages_fit_the_reason_the_pane_is_empty() {
        // Each pane names its own empty state; a filter with no hits and a
        // loading list are different situations and read differently.
        let base = AppState {
            pane: Pane::Playlists,
            ..Default::default()
        };
        assert!(base.empty_message().contains("No playlists"));

        // A filter that matched nothing wins over the pane-specific message —
        // it is the reason most likely to look like a bug.
        let filtering = AppState {
            pane: Pane::Playlists,
            filter: "zzz".into(),
            ..Default::default()
        };
        assert!(filtering.empty_message().contains("filter"));

        // Loading wins over the pane message but not over an active filter.
        let loading = AppState {
            pane: Pane::Songs,
            loading: true,
            ..Default::default()
        };
        assert_eq!(loading.empty_message(), "Loading…");

        // An open playlist reads differently from the list of playlists.
        let open = AppState {
            pane: Pane::Playlists,
            open_playlist: Some(ytm_core::PlaylistId::from("p1")),
            ..Default::default()
        };
        assert!(open.empty_message().contains("empty"));
    }

    #[test]
    fn tab_and_shift_tab_cycle_through_the_sources() {
        // Both resolved in the keymap from the first version but no reducer
        // handled either, so the keys did nothing at all.
        let mut s = AppState::default();
        assert_eq!(s.pane, Pane::Home);
        s.apply_input(InputAction::NextPane);
        assert_eq!(s.pane, Pane::Playlists);
        s.apply_input(InputAction::NextPane);
        assert_eq!(s.pane, Pane::Songs);
        s.apply_input(InputAction::PrevPane);
        assert_eq!(s.pane, Pane::Playlists);
    }

    #[test]
    fn tab_wraps_at_both_ends_rather_than_stopping() {
        let mut s = AppState::default();
        // Backwards from the first source reaches the last.
        s.apply_input(InputAction::PrevPane);
        assert_eq!(s.pane, Pane::Downloads);
        // And forwards from the last comes back to the first.
        s.apply_input(InputAction::NextPane);
        assert_eq!(s.pane, Pane::Home);
    }

    #[test]
    fn tab_moves_the_sidebar_highlight_with_the_pane() {
        // Tab reuses `goto_source`, so the highlight cannot drift from the pane
        // the way it would with a second, separate code path.
        let mut s = AppState::default();
        s.apply_input(InputAction::NextPane);
        assert_eq!(s.pane, Pane::Playlists);
        assert_eq!(s.sidebar_selected, 1);
    }

    #[test]
    fn enter_keeps_the_filter_and_leaves_the_field() {
        let mut s = AppState {
            pane: Pane::Songs,
            focus: Focus::Main,
            tracks: vec![Track::stub("v1", "Keep"), Track::stub("v2", "Drop")],
            ..Default::default()
        };
        s.apply_input(InputAction::OpenFilter);
        s.apply_input(InputAction::Char('k'));
        s.apply_input(InputAction::Confirm);
        assert_eq!(s.focus, Focus::Main);
        assert!(s.is_filtering(), "Enter keeps the filter");
        assert_eq!(s.list_len(), 1);
    }

    #[test]
    fn changing_pane_drops_the_filter() {
        // Otherwise the new pane hides rows for a reason the user cannot see.
        let mut s = AppState {
            pane: Pane::Songs,
            focus: Focus::Main,
            tracks: vec![Track::stub("v1", "Keep")],
            ..Default::default()
        };
        s.apply_input(InputAction::OpenFilter);
        s.apply_input(InputAction::Char('z'));
        s.set_pane(Pane::Playlists);
        assert!(!s.is_filtering());
    }

    #[test]
    fn zz_centres_the_selected_row() {
        let mut s = AppState {
            pane: Pane::Songs,
            focus: Focus::Main,
            viewport_rows: 10,
            tracks: (0..50)
                .map(|i| Track::stub(&format!("v{i}"), "T"))
                .collect(),
            selected: 30,
            ..Default::default()
        };
        s.apply_input(InputAction::CenterOnCursor);
        // Row 30 with a 10-row window sits 5 from the top.
        assert_eq!(s.scroll_offset, 25);
    }

    #[test]
    fn centring_near_the_top_does_not_scroll_past_it() {
        let mut s = AppState {
            pane: Pane::Songs,
            focus: Focus::Main,
            viewport_rows: 10,
            tracks: (0..50)
                .map(|i| Track::stub(&format!("v{i}"), "T"))
                .collect(),
            selected: 2,
            ..Default::default()
        };
        s.apply_input(InputAction::CenterOnCursor);
        assert_eq!(s.scroll_offset, 0, "there is nothing above row 0");
    }

    #[test]
    fn centring_near_the_bottom_keeps_the_window_full() {
        let mut s = AppState {
            pane: Pane::Songs,
            focus: Focus::Main,
            viewport_rows: 10,
            tracks: (0..20)
                .map(|i| Track::stub(&format!("v{i}"), "T"))
                .collect(),
            selected: 19,
            ..Default::default()
        };
        s.apply_input(InputAction::CenterOnCursor);
        // 20 rows, 10 visible: the furthest the window can start is 10, or the
        // list would render blank rows below the last track.
        assert_eq!(s.scroll_offset, 10);
    }

    #[test]
    fn half_page_keys_move_half_a_screen() {
        // Ctrl+D/Ctrl+U resolved from the very first keymap but nothing handled
        // them, so both keys silently did nothing.
        let mut s = AppState {
            pane: Pane::Songs,
            focus: Focus::Main,
            viewport_rows: 20,
            tracks: (0..100)
                .map(|i| Track::stub(&format!("v{i}"), "T"))
                .collect(),
            ..Default::default()
        };
        s.apply_input(InputAction::PageDown);
        assert_eq!(s.selected, 10);
        s.apply_input(InputAction::PageDown);
        assert_eq!(s.selected, 20);
        s.apply_input(InputAction::PageUp);
        assert_eq!(s.selected, 10);
    }

    #[test]
    fn paging_stops_at_the_ends_rather_than_wrapping() {
        let mut s = AppState {
            pane: Pane::Songs,
            focus: Focus::Main,
            viewport_rows: 20,
            tracks: (0..5).map(|i| Track::stub(&format!("v{i}"), "T")).collect(),
            ..Default::default()
        };
        s.apply_input(InputAction::PageDown);
        assert_eq!(s.selected, 4, "clamped to the last row");
        s.apply_input(InputAction::PageUp);
        assert_eq!(s.selected, 0);
        s.apply_input(InputAction::PageUp);
        assert_eq!(s.selected, 0, "no wrap to the bottom");
    }

    #[test]
    fn the_wheel_scrolls_the_view_without_dragging_the_cursor() {
        let mut s = AppState {
            pane: Pane::Songs,
            focus: Focus::Main,
            viewport_rows: 10,
            tracks: (0..50)
                .map(|i| Track::stub(&format!("v{i}"), "T"))
                .collect(),
            selected: 8,
            ..Default::default()
        };
        s.apply_input(InputAction::ScrollDown);
        assert_eq!(s.scroll_offset, 3);
        // Row 8 is still inside rows 3..13, so the cursor stays put.
        assert_eq!(s.selected, 8);
    }

    #[test]
    fn the_wheel_pulls_the_cursor_along_once_it_would_leave_the_view() {
        let mut s = AppState {
            pane: Pane::Songs,
            focus: Focus::Main,
            viewport_rows: 5,
            tracks: (0..50)
                .map(|i| Track::stub(&format!("v{i}"), "T"))
                .collect(),
            selected: 0,
            ..Default::default()
        };
        s.apply_input(InputAction::ScrollDown);
        // The window is now 3..8, so row 0 is off screen and the cursor follows
        // to the first visible row.
        assert_eq!(s.scroll_offset, 3);
        assert_eq!(s.selected, 3);
    }

    #[test]
    fn scrolling_up_at_the_top_is_a_no_op() {
        let mut s = AppState {
            pane: Pane::Songs,
            focus: Focus::Main,
            viewport_rows: 10,
            tracks: (0..50)
                .map(|i| Track::stub(&format!("v{i}"), "T"))
                .collect(),
            ..Default::default()
        };
        s.apply_input(InputAction::ScrollUp);
        assert_eq!(s.scroll_offset, 0);
        assert_eq!(s.selected, 0);
    }

    #[test]
    fn an_open_album_shows_its_tracks_and_h_leaves_again() {
        let mut s = AppState {
            pane: Pane::Albums,
            focus: Focus::Main,
            albums: vec![Album {
                id: AlbumId::from("MPREb_1"),
                title: "Blue Eyes".into(),
                artists: vec!["Honey".into()],
                year: None,
                thumbnail_url: None,
            }],
            ..Default::default()
        };
        assert_eq!(s.list_len(), 1, "the album list");
        assert_eq!(
            s.selected_album().map(|a| a.title.clone()),
            Some("Blue Eyes".to_owned()),
            "the cursor sits on an album row"
        );
        s.apply(AppEvent::AlbumTracksLoaded {
            id: AlbumId::from("MPREb_1"),
            name: "Blue Eyes".into(),
            tracks: vec![Track::stub("v1", "A song")],
        });
        assert_eq!(s.list_len(), 1);
        assert_eq!(
            s.selected_track().map(|t| t.title),
            Some("A song".to_owned()),
            "an open album's rows are tracks"
        );
        s.apply_input(InputAction::Left);
        assert!(
            s.open_album.is_none(),
            "`h` must leave the open album like any other nested list"
        );
        assert!(
            s.selected_track().is_none(),
            "closing must clear the tracks, not leave them behind"
        );
    }

    #[test]
    fn closing_an_album_returns_the_cursor_to_the_opened_row() {
        let album = |id: &str, title: &str| Album {
            id: AlbumId::from(id),
            title: title.into(),
            artists: vec!["Someone".into()],
            year: None,
            thumbnail_url: None,
        };
        let mut s = AppState {
            pane: Pane::Albums,
            focus: Focus::Main,
            albums: vec![
                album("a0", "Alpha"),
                album("a1", "Geogaddi"),
                album("a2", "Beta"),
            ],
            selected: 1,
            scroll_offset: 4,
            ..Default::default()
        };

        s.apply(AppEvent::AlbumTracksLoaded {
            id: AlbumId::from("a1"),
            name: "Geogaddi".into(),
            tracks: vec![Track::stub("v1", "A")],
        });
        assert_eq!(s.selected, 0, "opening starts on the first track");

        assert!(s.close_open_album());

        assert_eq!(s.selected, 1, "the cursor returns to the opened album");
        assert_eq!(s.selected_album().map(|a| a.id), Some(AlbumId::from("a1")));
        assert_eq!(s.scroll_offset, 0, "the renderer reveals the selected row");
    }

    #[test]
    fn closing_an_album_that_left_the_list_falls_back_to_the_top() {
        let albums = vec![Album {
            id: AlbumId::from("a0"),
            title: "Alpha".into(),
            artists: Vec::new(),
            year: None,
            thumbnail_url: None,
        }];
        let mut s = AppState {
            pane: Pane::Albums,
            focus: Focus::Main,
            albums,
            ..Default::default()
        };

        s.apply(AppEvent::AlbumTracksLoaded {
            id: AlbumId::from("gone"),
            name: "Gone".into(),
            tracks: vec![Track::stub("v1", "A")],
        });

        assert!(s.close_open_album());

        assert_eq!(s.selected, 0);
    }

    #[test]
    fn an_open_artist_shows_their_tracks_and_h_leaves_again() {
        let mut s = AppState {
            pane: Pane::Artists,
            focus: Focus::Main,
            artists: vec![Artist {
                id: ArtistId::from("UC1"),
                name: "Someone".into(),
                subscribers: None,
                thumbnail_url: None,
            }],
            ..Default::default()
        };
        assert_eq!(s.list_len(), 1, "the artist list");
        s.apply(AppEvent::ArtistTracksLoaded {
            id: ArtistId::from("UC1"),
            name: "Someone".into(),
            tracks: vec![Track::stub("v1", "A song")],
        });
        assert_eq!(s.list_len(), 1);
        assert_eq!(
            s.selected_track().map(|t| t.title),
            Some("A song".to_owned()),
            "an open artist's rows are tracks"
        );
        assert!(s.close_open_artist());
        assert!(
            s.selected_track().is_none(),
            "closing must clear the tracks, not leave them behind"
        );
    }

    #[test]
    fn closing_an_artist_returns_the_cursor_to_the_opened_row() {
        let artist = |id: &str, name: &str| Artist {
            id: ArtistId::from(id),
            name: name.into(),
            subscribers: None,
            thumbnail_url: None,
        };
        let mut s = AppState {
            pane: Pane::Artists,
            focus: Focus::Main,
            artists: vec![
                artist("ar0", "Alpha"),
                artist("ar1", "Aphex Twin"),
                artist("ar2", "Beta"),
            ],
            selected: 1,
            scroll_offset: 4,
            ..Default::default()
        };

        s.apply(AppEvent::ArtistTracksLoaded {
            id: ArtistId::from("ar1"),
            name: "Aphex Twin".into(),
            tracks: vec![Track::stub("v1", "A")],
        });
        assert_eq!(s.selected, 0, "opening starts on the first track");

        assert!(s.close_open_artist());

        assert_eq!(s.selected, 1, "the cursor returns to the opened artist");
        assert_eq!(
            s.selected_artist().map(|a| a.id),
            Some(ArtistId::from("ar1"))
        );
        assert_eq!(s.scroll_offset, 0, "the renderer reveals the selected row");
    }

    #[test]
    fn closing_an_artist_that_left_the_list_falls_back_to_the_top() {
        let mut s = AppState {
            pane: Pane::Artists,
            focus: Focus::Main,
            artists: vec![Artist {
                id: ArtistId::from("ar0"),
                name: "Alpha".into(),
                subscribers: None,
                thumbnail_url: None,
            }],
            ..Default::default()
        };

        s.apply(AppEvent::ArtistTracksLoaded {
            id: ArtistId::from("gone"),
            name: "Gone".into(),
            tracks: vec![Track::stub("v1", "A")],
        });

        assert!(s.close_open_artist());

        assert_eq!(s.selected, 0);
    }

    #[test]
    fn the_artists_pane_grows_a_query_row_when_its_search_opens() {
        // The bug: `S` focused the field but nothing drew it, so every later key
        // went into an invisible query and the pane looked frozen.
        let mut s = AppState {
            pane: Pane::Artists,
            focus: Focus::Main,
            ..Default::default()
        };
        assert!(!s.search_row_visible(), "no row before `S`");
        s.apply(AppEvent::Input(InputAction::OpenSearch));
        assert!(
            s.search_row_visible(),
            "`S` must put a field on screen, not just take focus"
        );
        assert_eq!(s.focus, Focus::SearchInput);
    }

    #[test]
    fn an_open_artist_hides_the_query_row() {
        // Their tracks are a list, not a search. Leaving the row up would claim
        // there is still a field to type in.
        let mut s = AppState {
            pane: Pane::Artists,
            focus: Focus::Main,
            ..Default::default()
        };
        s.apply(AppEvent::Input(InputAction::OpenSearch));
        s.apply(AppEvent::ArtistTracksLoaded {
            id: ArtistId::from("UC1"),
            name: "Someone".into(),
            tracks: vec![Track::stub("v1", "A song")],
        });
        assert!(!s.search_row_visible());
    }

    #[test]
    fn the_search_pane_always_has_its_query_row() {
        // It is drawn unconditionally, empty query or not. The click math used to
        // decide otherwise, so a click in an unused Search pane hit the row above.
        let s = AppState {
            pane: Pane::Search,
            ..Default::default()
        };
        assert!(s.search_row_visible());
    }

    #[test]
    fn leaving_the_artists_pane_clears_its_search() {
        // The two panes share one query buffer. Without this, typing an artist
        // name and then switching to Search showed that name already in the
        // field, as if the user had searched for it there.
        let mut s = AppState {
            pane: Pane::Artists,
            focus: Focus::Main,
            ..Default::default()
        };
        s.apply(AppEvent::Input(InputAction::OpenSearch));
        s.search_query = "sabrina".into();
        s.set_pane(Pane::Search);
        assert!(s.search_query.is_empty(), "the query must not follow");
        assert!(!s.artist_search_active);
    }

    #[test]
    fn visible_tracks_borrows_rather_than_cloning_the_list() {
        // The render path calls this every frame and then uses ~20 rows. Cloning
        // the whole list cost ~7 allocations per track per frame.
        let s = songs(5);

        let rows = s.visible_tracks();
        assert_eq!(rows.len(), 5);
        // The borrow must point into `s.tracks`, not at a copy.
        assert!(
            std::ptr::eq(rows[0], &s.tracks[0]),
            "visible_tracks must borrow from the source list"
        );
    }

    #[test]
    fn a_filtered_view_still_borrows_and_still_filters() {
        let mut s = AppState {
            pane: Pane::Songs,
            tracks: ["alpha", "beta", "gamma"]
                .iter()
                .enumerate()
                .map(|(i, name)| Track {
                    artists: Vec::new(),
                    ..Track::stub(&format!("v{i}"), name)
                })
                .collect(),
            filter: "A".to_owned(),
            ..Default::default()
        };

        let rows = s.visible_tracks();
        // Case-insensitive substring: alpha, beta, and gamma all contain "a".
        assert_eq!(rows.len(), 3);
        assert!(std::ptr::eq(rows[0], &s.tracks[0]));

        s.filter = "gam".to_owned();
        let rows = s.visible_tracks();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "gamma");
        assert!(
            std::ptr::eq(rows[0], &s.tracks[2]),
            "a filtered row must still be a borrow into the source"
        );
    }

    #[test]
    fn the_filter_is_case_insensitive_in_both_directions() {
        // Pins the behaviour before the implementation changes underneath it.
        let mut s = AppState {
            filter: "GAM".to_owned(),
            ..Default::default()
        };
        assert!(s.matches_filter("gamma"));
        s.filter = "gam".to_owned();
        assert!(s.matches_filter("GAMMA"));
        s.filter = "MmA".to_owned();
        assert!(s.matches_filter("gamma"));
        s.filter = "zzz".to_owned();
        assert!(!s.matches_filter("gamma"));
        s.filter = String::new();
        assert!(s.matches_filter("anything"), "an empty filter matches all");
    }

    #[test]
    fn the_filter_matches_at_the_start_end_and_whole_of_a_string() {
        let mut s = AppState::default();
        for (needle, hay, want) in [
            ("ga", "gamma", true),
            ("ma", "gamma", true),
            ("gamma", "gamma", true),
            ("gammaa", "gamma", false),
            ("", "gamma", true),
            ("a", "", false),
        ] {
            s.filter = needle.to_owned();
            assert_eq!(s.matches_filter(hay), want, "{needle:?} in {hay:?}");
        }
    }

    #[test]
    fn a_non_ascii_filter_still_matches_case_insensitively() {
        // Titles are CJK and accented Latin often enough that an ASCII-only
        // lowercase would be a real regression.
        let mut s = AppState {
            filter: "É".to_owned(),
            ..Default::default()
        };
        assert!(s.matches_filter("café"), "accented match must survive");
        s.filter = "café".to_owned();
        assert!(s.matches_filter("CAFÉ AU LAIT"));
    }

    #[test]
    fn opening_an_artist_does_not_clobber_the_library_songs() {
        // artist_tracks is a separate field for exactly this reason: reusing
        // `tracks` would lose the Fav pane's rows and make list_len disagree
        // with the screen after going back.
        let mut s = AppState {
            pane: Pane::Artists,
            focus: Focus::Main,
            tracks: vec![Track::stub("lib1", "Library song")],
            ..Default::default()
        };
        s.apply(AppEvent::ArtistTracksLoaded {
            id: ArtistId::from("UC1"),
            name: "Someone".into(),
            tracks: vec![Track::stub("v1", "Artist song")],
        });
        s.close_open_artist();
        s.set_pane(Pane::Songs);
        assert_eq!(
            s.selected_track().map(|t| t.title),
            Some("Library song".to_owned())
        );
    }

    #[test]
    fn downloads_pane_is_navigable_and_lists_downloaded_tracks() {
        let mut state = AppState::default();
        state.set_pane(Pane::Downloads);
        assert_eq!(state.pane, Pane::Downloads);
    }

    #[test]
    fn downloaded_track_saved_adds_to_downloaded_tracks_and_toasts() {
        let mut state = AppState::default();
        let track = Track::stub("dl1", "Downloaded Song");
        state.apply(AppEvent::DownloadedTrackSaved(track.clone()));

        assert_eq!(state.downloaded_tracks, vec![track]);
        assert!(
            state
                .toasts
                .iter()
                .any(|t| t.text.contains("Downloaded \"Downloaded Song\""))
        );
    }

    /// A four-row queue with `current` playing and the cursor on `selected`.
    fn queue_with_current(current: usize, selected: usize) -> AppState {
        AppState {
            pane: Pane::Queue,
            focus: Focus::Main,
            queue: vec![
                Track::stub("q0", "First"),
                Track::stub("q1", "Second"),
                Track::stub("q2", "Third"),
                Track::stub("q3", "Fourth"),
            ],
            queue_current: Some(current),
            selected,
            ..Default::default()
        }
    }

    #[test]
    fn auto_advance_follows_playback_when_the_cursor_is_on_the_current_row() {
        let mut s = queue_with_current(0, 0);
        let tracks = s.queue.clone();

        // The actor emits QueueChanged before TrackChanged when a song ends.
        s.apply(AppEvent::Player(PlayerEvent::QueueChanged {
            tracks,
            current: Some(1),
        }));
        s.apply(AppEvent::Player(PlayerEvent::TrackChanged(Some(
            Track::stub("q1", "Second"),
        ))));

        assert_eq!(s.selected, 1, "the highlight follows the new track");
        assert_eq!(s.queue_index_of_selected(), Some(1));
    }

    #[test]
    fn a_manual_next_moves_the_cursor_onto_the_new_current_row() {
        let mut s = queue_with_current(1, 1);
        let tracks = s.queue.clone();

        // Next re-emits the queue with the same tracks and a new current.
        s.apply(AppEvent::Player(PlayerEvent::QueueChanged {
            tracks,
            current: Some(2),
        }));

        assert_eq!(s.selected, 2, "the highlight follows the next track");
        assert_eq!(s.queue_index_of_selected(), Some(2));
    }

    #[test]
    fn a_user_moved_cursor_is_not_stolen_when_playback_advances() {
        let mut s = queue_with_current(0, 2);
        let tracks = s.queue.clone();

        s.apply(AppEvent::Player(PlayerEvent::QueueChanged {
            tracks,
            current: Some(1),
        }));

        assert_eq!(s.selected, 2, "the cursor stays where the user put it");
        assert_eq!(s.queue_index_of_selected(), Some(2));
    }

    #[test]
    fn a_filtered_queue_follows_the_exact_duplicate_occurrence() {
        let tracks = vec![
            Track::stub("dup", "blue"),
            Track::stub("x", "nothing"),
            Track::stub("dup", "blue"),
        ];
        let mut s = AppState {
            pane: Pane::Queue,
            focus: Focus::Main,
            queue: tracks.clone(),
            queue_current: Some(0),
            selected: 0,
            filter: "blu".into(),
            ..Default::default()
        };

        s.apply(AppEvent::Player(PlayerEvent::QueueChanged {
            tracks,
            current: Some(2),
        }));

        assert_eq!(
            s.selected, 1,
            "visible row 1 is the second occurrence, not the first copy"
        );
        assert_eq!(s.queue_index_of_selected(), Some(2));
    }

    #[test]
    fn queue_follow_does_not_steal_the_cursor_from_the_sidebar() {
        let mut s = AppState {
            focus: Focus::Sidebar,
            ..queue_with_current(0, 0)
        };
        let tracks = s.queue.clone();

        s.apply(AppEvent::Player(PlayerEvent::QueueChanged {
            tracks,
            current: Some(1),
        }));

        assert_eq!(s.selected, 0, "the user is not browsing the queue list");
    }

    #[test]
    fn a_queue_that_runs_out_leaves_the_cursor_where_it_was() {
        let mut s = queue_with_current(0, 0);
        let tracks = s.queue.clone();

        s.apply(AppEvent::Player(PlayerEvent::QueueChanged {
            tracks,
            current: None,
        }));

        assert_eq!(s.queue_current, None);
        assert_eq!(s.selected, 0, "no new current, so no row to follow");
    }

    #[test]
    fn queue_changed_clamps_selection_when_in_queue_pane() {
        let mut state = AppState {
            pane: Pane::Queue,
            queue: (0..100)
                .map(|i| Track::stub(&format!("t{i}"), &format!("Track {i}")))
                .collect(),
            selected: 68,
            scroll_offset: 40,
            ..Default::default()
        };

        let new_queue: Vec<Track> = (0..48)
            .map(|i| Track::stub(&format!("t{i}"), &format!("Track {i}")))
            .collect();
        state.apply(AppEvent::Player(PlayerEvent::QueueChanged {
            tracks: new_queue,
            current: Some(0),
        }));

        assert_eq!(state.selected, 47, "selection must be clamped to 47");
        assert!(state.scroll_offset <= 47);
    }

    #[test]
    fn clear_marks_resets_marked_and_visual_mode() {
        let mut state = AppState::default();
        state.marked.insert(VideoId::from("v1"));
        state.visual_anchor = Some(3);
        state.marks_before_visual.insert(VideoId::from("v0"));

        state.clear_marks();

        assert!(state.marked.is_empty());
        assert_eq!(state.visual_anchor, None);
        assert!(state.marks_before_visual.is_empty());
    }

    #[test]
    fn begin_mutation_clamps_selection_on_deletion() {
        let mut state = AppState {
            pane: Pane::Playlists,
            open_playlist: None,
            playlists: vec![Playlist::stub("p1", "P1"), Playlist::stub("p2", "P2")],
            selected: 1,
            ..Default::default()
        };

        state.begin_mutation(Mutation::DeletePlaylist {
            id: PlaylistId::from("p2"),
            index: 1,
            snapshot: state.playlists[1].clone(),
        });

        assert_eq!(
            state.selected, 0,
            "selection must be clamped to remaining playlist"
        );
    }

    #[test]
    fn visible_row_thumbnails_follow_the_scroll_window() {
        // The loop must fetch only what the renderer can draw this frame, not a
        // whole library. `selected` below the viewport moves the window down.
        let s = AppState {
            pane: Pane::Songs,
            tracks: (0..6)
                .map(|i| Track {
                    thumbnail_url: Some(format!("https://example.com/{i}.jpg")),
                    ..Track::stub(&format!("v{i}"), &format!("Track {i}"))
                })
                .collect(),
            selected: 3,
            scroll_offset: 0,
            viewport_rows: 2,
            ..Default::default()
        };

        assert_eq!(
            s.visible_row_thumbnails(),
            vec!["https://example.com/2.jpg", "https://example.com/3.jpg",],
            "only the two rows in view may be fetched"
        );
    }

    #[test]
    fn visible_row_thumbnails_skip_home_headings() {
        let item = |title: &str, url: &str| {
            HomeRow::Item(HomeItem {
                title: title.into(),
                subtitle: String::new(),
                target: HomeTarget::Track(VideoId::from(title)),
                thumbnail_url: Some(url.into()),
            })
        };
        let s = AppState {
            pane: Pane::Home,
            home_rows: vec![
                HomeRow::Heading("Quick picks".into()),
                item("one", "https://example.com/1.jpg"),
                HomeRow::Heading("Listen again".into()),
                item("two", "https://example.com/2.jpg"),
            ],
            viewport_rows: 4,
            ..Default::default()
        };

        assert_eq!(
            s.visible_row_thumbnails(),
            vec!["https://example.com/1.jpg", "https://example.com/2.jpg",],
            "headings consume rows but have no cover"
        );
    }

    #[test]
    fn visible_row_thumbnails_come_from_playlist_rows() {
        let s = AppState {
            pane: Pane::Playlists,
            playlists: vec![
                Playlist {
                    thumbnail_url: Some("https://example.com/p1.jpg".into()),
                    ..Playlist::stub("p1", "One")
                },
                Playlist::stub("p2", "No cover"),
                Playlist {
                    thumbnail_url: Some("https://example.com/p3.jpg".into()),
                    ..Playlist::stub("p3", "Three")
                },
            ],
            viewport_rows: 3,
            ..Default::default()
        };

        assert_eq!(
            s.visible_row_thumbnails(),
            vec!["https://example.com/p1.jpg", "https://example.com/p3.jpg",]
        );
    }

    #[test]
    fn visible_row_thumbnails_come_from_album_rows() {
        let album = |id: &str, url: Option<&str>| Album {
            id: AlbumId::from(id),
            title: id.into(),
            artists: Vec::new(),
            year: None,
            thumbnail_url: url.map(str::to_owned),
        };
        let s = AppState {
            pane: Pane::Albums,
            albums: vec![
                album("a1", Some("https://example.com/a1.jpg")),
                album("a2", None),
            ],
            viewport_rows: 2,
            ..Default::default()
        };

        assert_eq!(
            s.visible_row_thumbnails(),
            vec!["https://example.com/a1.jpg"]
        );
    }

    #[test]
    fn visible_row_thumbnails_come_from_artist_rows() {
        let artist = |id: &str, url: Option<&str>| ytm_core::Artist {
            id: ytm_core::ArtistId::from(id),
            name: id.into(),
            subscribers: None,
            thumbnail_url: url.map(str::to_owned),
        };
        let s = AppState {
            pane: Pane::Artists,
            artists: vec![
                artist("ar1", None),
                artist("ar2", Some("https://example.com/ar2.jpg")),
            ],
            viewport_rows: 2,
            ..Default::default()
        };

        assert_eq!(
            s.visible_row_thumbnails(),
            vec!["https://example.com/ar2.jpg"]
        );
    }

    #[test]
    fn visible_row_thumbnails_come_from_an_open_playlist() {
        // An open playlist draws its tracks, not the playlist list, so the
        // covers must come from the same source the renderer slices.
        let s = AppState {
            pane: Pane::Playlists,
            open_playlist: Some(PlaylistId::from("p1")),
            tracks: vec![
                Track {
                    thumbnail_url: Some("https://example.com/t1.jpg".into()),
                    ..Track::stub("v1", "One")
                },
                Track::stub("v2", "No cover"),
            ],
            viewport_rows: 2,
            ..Default::default()
        };

        assert_eq!(
            s.visible_row_thumbnails(),
            vec!["https://example.com/t1.jpg"]
        );
    }

    #[test]
    fn visible_row_thumbnails_deduplicate_in_row_order() {
        // Home shelves and queues repeat tracks. Fetching the same cover twice
        // would burn the per-tick budget and the cache's in-flight guard.
        let s = AppState {
            pane: Pane::Songs,
            tracks: vec![
                Track {
                    thumbnail_url: Some("https://example.com/a.jpg".into()),
                    ..Track::stub("v1", "One")
                },
                Track {
                    thumbnail_url: Some("https://example.com/b.jpg".into()),
                    ..Track::stub("v2", "Two")
                },
                Track {
                    thumbnail_url: Some("https://example.com/a.jpg".into()),
                    ..Track::stub("v3", "Three")
                },
            ],
            viewport_rows: 3,
            ..Default::default()
        };

        assert_eq!(
            s.visible_row_thumbnails(),
            vec!["https://example.com/a.jpg", "https://example.com/b.jpg",],
            "the first occurrence keeps its place and repeats are dropped"
        );
    }

    #[test]
    fn visible_row_thumbnails_skip_empty_urls() {
        let s = AppState {
            pane: Pane::Songs,
            tracks: vec![
                Track {
                    thumbnail_url: Some(String::new()),
                    ..Track::stub("v1", "Empty")
                },
                Track {
                    thumbnail_url: Some("   ".into()),
                    ..Track::stub("v2", "Whitespace")
                },
                Track::stub("v3", "None"),
                Track {
                    thumbnail_url: Some("https://example.com/ok.jpg".into()),
                    ..Track::stub("v4", "Real")
                },
            ],
            viewport_rows: 4,
            ..Default::default()
        };

        assert_eq!(
            s.visible_row_thumbnails(),
            vec!["https://example.com/ok.jpg"],
            "a blank URL would request the CDN root and fail forever"
        );
    }

    #[test]
    fn visible_row_thumbnails_use_the_row_cache_key() {
        // Fetch and draw must ask for the same size or every lookup misses.
        let s = AppState {
            pane: Pane::Songs,
            tracks: vec![Track {
                thumbnail_url: Some("https://example.com/a.jpg=w120-h120-l90-rj".into()),
                ..Track::stub("v1", "One")
            }],
            viewport_rows: 1,
            ..Default::default()
        };

        assert_eq!(
            s.visible_row_thumbnails(),
            vec!["https://example.com/a.jpg=w64-h64-l90-rj"]
        );
    }

    #[test]
    fn visible_row_thumbnails_are_empty_with_no_viewport() {
        // Before the first frame `viewport_rows` is zero. Navigation floors it
        // at one so keys still work; fetching must not, because no row is on
        // screen and the first tick would request a cover nobody can see.
        let s = AppState {
            pane: Pane::Songs,
            tracks: vec![Track {
                thumbnail_url: Some("https://example.com/a.jpg".into()),
                ..Track::stub("v1", "One")
            }],
            viewport_rows: 0,
            ..Default::default()
        };

        assert!(s.visible_row_thumbnails().is_empty());
    }

    #[test]
    fn visible_row_thumbnails_come_from_an_open_album() {
        let s = AppState {
            pane: Pane::Albums,
            open_album: Some((AlbumId::from("a1"), "Geogaddi".into())),
            album_tracks: vec![
                Track {
                    thumbnail_url: Some("https://example.com/at1.jpg".into()),
                    ..Track::stub("v1", "One")
                },
                Track::stub("v2", "No cover"),
            ],
            viewport_rows: 2,
            ..Default::default()
        };

        assert_eq!(
            s.visible_row_thumbnails(),
            vec!["https://example.com/at1.jpg"]
        );
    }

    #[test]
    fn visible_row_thumbnails_come_from_an_open_artist() {
        let s = AppState {
            pane: Pane::Artists,
            open_artist: Some((ytm_core::ArtistId::from("ar1"), "Aphex Twin".into())),
            artist_tracks: vec![
                Track::stub("v1", "No cover"),
                Track {
                    thumbnail_url: Some("https://example.com/rt1.jpg".into()),
                    ..Track::stub("v2", "Two")
                },
            ],
            viewport_rows: 2,
            ..Default::default()
        };

        assert_eq!(
            s.visible_row_thumbnails(),
            vec!["https://example.com/rt1.jpg"]
        );
    }

    #[test]
    fn visible_row_thumbnails_come_from_search_results() {
        let s = AppState {
            pane: Pane::Search,
            search_results: vec![Track {
                thumbnail_url: Some("https://example.com/s1.jpg".into()),
                ..Track::stub("v1", "Found")
            }],
            viewport_rows: 1,
            ..Default::default()
        };

        assert_eq!(
            s.visible_row_thumbnails(),
            vec!["https://example.com/s1.jpg"]
        );
    }

    #[test]
    fn visible_row_thumbnails_come_from_the_queue() {
        let s = AppState {
            pane: Pane::Queue,
            queue: vec![Track {
                thumbnail_url: Some("https://example.com/q1.jpg".into()),
                ..Track::stub("v1", "Queued")
            }],
            viewport_rows: 1,
            ..Default::default()
        };

        assert_eq!(
            s.visible_row_thumbnails(),
            vec!["https://example.com/q1.jpg"]
        );
    }

    #[test]
    fn visible_row_thumbnails_come_from_downloads() {
        let s = AppState {
            pane: Pane::Downloads,
            downloaded_tracks: vec![Track {
                thumbnail_url: Some("https://example.com/d1.jpg".into()),
                ..Track::stub("v1", "Downloaded")
            }],
            viewport_rows: 1,
            ..Default::default()
        };

        assert_eq!(
            s.visible_row_thumbnails(),
            vec!["https://example.com/d1.jpg"]
        );
    }

    #[test]
    fn visible_row_thumbnails_skip_headings_at_the_top_of_a_scrolled_home() {
        let item = |title: &str, url: &str| {
            HomeRow::Item(HomeItem {
                title: title.into(),
                subtitle: String::new(),
                target: HomeTarget::Track(VideoId::from(title)),
                thumbnail_url: Some(url.into()),
            })
        };
        let s = AppState {
            pane: Pane::Home,
            home_rows: vec![
                HomeRow::Heading("Quick picks".into()),
                item("one", "https://example.com/1.jpg"),
                HomeRow::Heading("Listen again".into()),
                item("two", "https://example.com/2.jpg"),
                HomeRow::Heading("More".into()),
                item("three", "https://example.com/3.jpg"),
            ],
            selected: 3,
            // The window starts on the "Listen again" heading.
            scroll_offset: 2,
            viewport_rows: 2,
            ..Default::default()
        };

        assert_eq!(
            s.visible_row_thumbnails(),
            vec!["https://example.com/2.jpg"],
            "a heading at the top of the window must not shift the item's cover"
        );
    }

    #[test]
    fn visible_row_thumbnails_clamp_an_out_of_range_selection() {
        // Selection can outlive the list it indexed (a load replaces rows).
        // The fetch window must clamp like the renderer rather than index past
        // the end or request nothing at all.
        let s = AppState {
            pane: Pane::Songs,
            tracks: (0..4)
                .map(|i| Track {
                    thumbnail_url: Some(format!("https://example.com/{i}.jpg")),
                    ..Track::stub(&format!("v{i}"), &format!("Track {i}"))
                })
                .collect(),
            selected: 999,
            scroll_offset: 999,
            viewport_rows: 2,
            ..Default::default()
        };

        assert_eq!(
            s.visible_row_thumbnails(),
            vec!["https://example.com/3.jpg"]
        );
    }

    #[test]
    fn visible_row_thumbnails_do_not_panic_when_rows_are_shorter_than_list_len() {
        // Search's `list_len` is the unfiltered result count, while the widget
        // draws the filtered `visible_tracks`. A stale filter used to make the
        // slice index past the shorter vector and panic the UI thread.
        let s = AppState {
            pane: Pane::Search,
            search_results: vec![Track::stub("v1", "One"), Track::stub("v2", "Two")],
            filter: "no such row".into(),
            viewport_rows: 1,
            ..Default::default()
        };

        assert!(s.visible_row_thumbnails().is_empty());
    }
}
