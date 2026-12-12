//! Everything that can change the app. The event loop's only vocabulary.

use ytm_core::{Album, AlbumId, Artist, Playlist, PlaylistId, Track};
use ytm_player::player::PlayerEvent;

/// A key press already resolved through the keymap into an intent.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum InputAction {
    Quit,
    /// Ctrl+C. Bypasses `behaviour.confirm_on_quit`: the keymap treats this
    /// as the escape hatch that nothing may shadow, a confirm included.
    ForceQuit,
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    Left,
    Right,
    Confirm,
    Cancel,
    NextPane,
    PrevPane,
    GoTo(u8),
    TogglePause,
    NextTrack,
    PrevTrack,
    SeekForward,
    SeekBack,
    VolumeUp,
    VolumeDown,
    ToggleMute,
    ToggleShuffle,
    CycleRepeat,
    OpenSearch,
    /// Start a live filter over the rows on screen (`/`). Local, no request.
    OpenFilter,
    /// Scroll the list without moving the cursor off it (mouse wheel).
    ScrollUp,
    ScrollDown,
    /// Centre the selected row in the viewport (`zz`, from vim).
    CenterOnCursor,
    /// Select and reveal the currently playing row.
    FocusCurrent,
    OpenQueue,
    OpenHelp,
    /// Open or toggle the live synced lyrics overlay (`y`).
    OpenLyrics,
    /// Switch between the original script and pronunciation in Latin letters.
    ToggleRomanization,
    AddToQueue,
    PlayNext,
    /// Reorder the selected queue entry (FR-Q3). Queue-only.
    MoveEntryUp,
    MoveEntryDown,
    ClearQueue,
    CreatePlaylist,
    RenamePlaylist,
    DeletePlaylist,
    RemoveFromPlaylist,
    AddToPlaylist,
    Refresh,
    ToggleMark,
    /// Start/stop a range selection anchored at the current row (visual mode).
    ToggleVisual,
    /// Cycle to the next built-in theme.
    CycleTheme,
    ToggleAdaptive,
    /// Open config.toml in $EDITOR, reloading keys and theme on exit.
    EditConfig,
    /// Download track(s) for offline listening.
    Download,
    Char(char),
    Backspace,
    /// Delete the character under/after the cursor (`Delete`).
    DeleteCharForward,
    /// Delete the word before the cursor (Ctrl+W).
    DeleteWordBack,
    /// Move the cursor a word at a time (Ctrl+Left / Ctrl+Right).
    WordLeft,
    WordRight,
    /// Move the cursor one character (Left/Right inside a text field).
    CharLeft,
    CharRight,
    /// Jump to the start/end of the line (Ctrl+A / Ctrl+E).
    LineStart,
    LineEnd,
}

#[derive(Debug)]
pub enum AppEvent {
    Input(InputAction),
    Player(PlayerEvent),
    Tick,
    Resize,

    PlaylistsLoaded(Vec<Playlist>),
    LibrarySongsLoaded(Vec<Track>),
    DownloadedTracksLoaded(Vec<Track>),
    DownloadedTrackSaved(Track),
    EnqueueTracks {
        tracks: Vec<Track>,
        play_next: bool,
        toast: Option<String>,
    },
    AlbumsLoaded(Vec<Album>),
    ArtistsLoaded(Vec<Artist>),
    PlaylistTracksLoaded {
        id: PlaylistId,
        tracks: Vec<Track>,
    },
    /// Artists found by searching, replacing the library list (FR-B7).
    ArtistSearchResults {
        query: String,
        artists: Vec<Artist>,
    },
    /// The home feed's shelves (FR-B6).
    HomeLoaded(Vec<ytm_core::HomeShelf>),
    /// An artist's top tracks, with the name for the heading (FR-B7).
    ArtistTracksLoaded {
        id: ytm_core::ArtistId,
        name: String,
        tracks: Vec<Track>,
    },
    /// An album's songs, with the title for the heading.
    AlbumTracksLoaded {
        id: AlbumId,
        name: String,
        tracks: Vec<Track>,
    },
    SearchResults {
        query: String,
        tracks: Vec<Track>,
    },

    /// Album art bytes arrived and decoded. Carries the URL and an optional
    /// precomputed adaptive palette (extracted off the UI thread) so a late
    /// response can be cached without stalling the frame.
    ArtLoaded {
        url: String,
        image: Box<image::DynamicImage>,
        palette: Option<crate::theme::Theme>,
    },
    /// Art could not be fetched or decoded. Not shown to the user: FR-U5 makes
    /// art optional, and a toast per missing thumbnail would be noise.
    ArtFailed {
        url: String,
    },

    /// A two-line list row's cover arrived and decoded. Row covers are optional
    /// (FR-U5): a missing or late one leaves the dim `♪` placeholder in place.
    RowArtLoaded {
        url: String,
        image: Box<image::DynamicImage>,
    },
    /// A row cover could not be fetched or decoded. Never surfaced to the user;
    /// it only stops the event loop retrying a dead URL every tick.
    RowArtFailed {
        url: String,
    },

    /// Synced or plain lyrics fetched for `video_id`.
    LyricsLoaded {
        video_id: ytm_core::VideoId,
        lyrics: Option<ytm_core::lyrics::Lyrics>,
    },
    /// Lyrics fetch failed with a human-readable error message.
    LyricsFailed {
        video_id: ytm_core::VideoId,
        message: String,
    },

    /// A mutation succeeded server-side; `token` matches the optimistic edit.
    /// `real_id` is the server's id for a create, which replaces the temp one.
    MutationOk {
        token: u64,
        real_id: Option<PlaylistId>,
        message: String,
    },
    /// A mutation failed; roll back the edit tagged with `token`.
    MutationFailed {
        token: u64,
        message: String,
    },

    /// Background downloads do not own a pane loading indicator.
    DownloadFailed(String),
    Error(String),
}
