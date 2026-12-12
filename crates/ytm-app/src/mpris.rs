//! OS media-key and now-playing integration (FR-U6). Entirely optional:
//! if the platform bus is unavailable, the app runs exactly as before.

use souvlaki::{MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, PlatformConfig};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use ytm_player::player::PlayerCommand;

#[cfg(test)]
pub fn to_command(ev: MediaControlEvent) -> Option<PlayerCommand> {
    to_command_with_step(ev, 5)
}

pub fn to_command_with_step(ev: MediaControlEvent, seek_step_secs: i64) -> Option<PlayerCommand> {
    let step = seek_step_secs.max(1);
    Some(match ev {
        MediaControlEvent::Toggle => PlayerCommand::TogglePause,
        MediaControlEvent::Play => PlayerCommand::Resume,
        MediaControlEvent::Pause => PlayerCommand::Pause,
        MediaControlEvent::Next => PlayerCommand::Next,
        MediaControlEvent::Previous => PlayerCommand::Previous,
        MediaControlEvent::Stop => PlayerCommand::Stop,
        // souvlaki documents this as "intended to be 0.0-1.0, but other values
        // are also accepted", so clamp before casting — a negative would wrap.
        MediaControlEvent::SetVolume(v) => {
            PlayerCommand::SetVolume((v.clamp(0.0, 1.0) * 100.0).round() as u8)
        }
        MediaControlEvent::SetPosition(souvlaki::MediaPosition(d)) => {
            PlayerCommand::SeekAbsolute(d.as_secs())
        }
        MediaControlEvent::SeekBy(souvlaki::SeekDirection::Forward, d) => {
            PlayerCommand::SeekRelative((d.as_secs_f64().round() as i64).max(1))
        }
        MediaControlEvent::SeekBy(souvlaki::SeekDirection::Backward, d) => {
            PlayerCommand::SeekRelative(-((d.as_secs_f64().round() as i64).max(1)))
        }
        MediaControlEvent::Seek(souvlaki::SeekDirection::Forward) => {
            PlayerCommand::SeekRelative(step)
        }
        MediaControlEvent::Seek(souvlaki::SeekDirection::Backward) => {
            PlayerCommand::SeekRelative(-step)
        }
        _ => return None,
    })
}

/// Owned metadata, so it is testable without a live bus. `souvlaki::MediaMetadata`
/// borrows every field, which cannot outlive a function building it from `AppState`;
/// owning it here is what makes the mapping a pure function.
#[cfg(test)]
pub struct OwnedMetadata {
    pub title: Option<String>,
    pub artist: Option<String>,
    #[allow(dead_code)]
    pub album: Option<String>,
    pub cover_url: Option<String>,
    pub duration: Option<std::time::Duration>,
}

#[cfg(test)]
pub fn metadata_of(s: &ytm_tui::app::AppState) -> OwnedMetadata {
    match &s.now_playing {
        None => OwnedMetadata {
            title: None,
            artist: None,
            album: None,
            cover_url: None,
            duration: None,
        },
        Some(t) => {
            let dur = if s.duration.as_secs() > 0 {
                s.duration
            } else {
                t.duration
            };
            OwnedMetadata {
                title: Some(t.title.clone()),
                artist: Some(t.artist_display()),
                album: t.album.clone(),
                cover_url: t.thumbnail_url.clone(),
                duration: if dur.as_secs() > 0 {
                    Some(std::time::Duration::from_secs(dur.as_secs()))
                } else {
                    None
                },
            }
        }
    }
}

/// MPRIS playback status from our own state. Kept separate from metadata
/// because the two change at different times: status on every pause, metadata
/// only on a track change.
pub fn playback_of(s: &ytm_tui::app::AppState) -> MediaPlayback {
    use ytm_player::player::PlaybackState as P;
    let progress = Some(souvlaki::MediaPosition(std::time::Duration::from_secs(
        s.position.as_secs(),
    )));
    match s.playback {
        P::Playing => MediaPlayback::Playing { progress },
        P::Paused => MediaPlayback::Paused { progress },
        // Loading is resolving the URL/buffering; report Paused at 0 so desktop widgets
        // keep metadata visible without advancing their seekbar ahead of real audio.
        P::Loading => MediaPlayback::Paused {
            progress: Some(souvlaki::MediaPosition(std::time::Duration::ZERO)),
        },
        P::Stopped => MediaPlayback::Stopped,
    }
}

/// Handle to OS media controls (MPRIS on Linux, SMTC on Windows, NowPlaying on macOS).
/// Keeps any platform message-pump window alive for the duration of the session.
pub struct MediaHandle {
    controls: MediaControls,
    #[cfg(windows)]
    _win_window: Option<win_smtc::HiddenWindow>,
}

/// Push only the current track metadata to the OS, borrowing directly from
/// `AppState` without cloning title/album/cover strings.
pub fn update_metadata(handle: &mut MediaHandle, s: &ytm_tui::app::AppState) {
    let res = match &s.now_playing {
        None => handle.controls.set_metadata(MediaMetadata {
            title: None,
            album: None,
            artist: None,
            cover_url: None,
            duration: None,
        }),
        Some(t) => {
            let dur_secs = if s.duration.as_secs() > 0 {
                s.duration.as_secs()
            } else {
                t.duration.as_secs()
            };
            let artist = t.artist_display_cow();
            handle.controls.set_metadata(MediaMetadata {
                title: Some(t.title.as_str()),
                album: t.album.as_deref(),
                artist: Some(artist.as_ref()),
                cover_url: t.thumbnail_url.as_deref(),
                duration: (dur_secs > 0).then(|| std::time::Duration::from_secs(dur_secs)),
            })
        }
    };
    if let Err(e) = res {
        tracing::debug!(error = ?e, "could not set OS media metadata");
    }
}

/// Push only the current playback status/position to the OS.
pub fn update_playback(handle: &mut MediaHandle, s: &ytm_tui::app::AppState) {
    if let Err(e) = handle.controls.set_playback(playback_of(s)) {
        tracing::debug!(error = ?e, "could not set OS media playback status");
    }
}

/// Push volume change to the OS (supported by MPRIS on Linux; Windows SMTC does
/// not expose per-app volume properties).
pub fn update_volume(handle: &mut MediaHandle, volume: u8) {
    #[cfg(target_os = "linux")]
    if let Err(e) = handle.controls.set_volume(volume as f64 / 100.0) {
        tracing::debug!(error = ?e, "could not set OS media volume");
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (handle, volume);
}

/// Push the current track and playback status to the OS.
pub fn update(handle: &mut MediaHandle, s: &ytm_tui::app::AppState) {
    update_metadata(handle, s);
    update_playback(handle, s);
}

/// Returns `None` when the platform has no media-control bus — not an error. The
/// handler runs on souvlaki's own thread, so it may only send: it has no access to
/// `AppState`, which the event loop owns.
#[cfg(test)]
pub fn attach(tx: tokio::sync::mpsc::UnboundedSender<PlayerCommand>) -> Option<MediaHandle> {
    attach_with_seek_step(tx, Arc::new(AtomicI64::new(5)))
}

/// Same as [`attach`], honoring a live-configurable seek step for OS media-key
/// `Seek` events.
pub fn attach_with_seek_step(
    tx: tokio::sync::mpsc::UnboundedSender<PlayerCommand>,
    seek_step_secs: Arc<AtomicI64>,
) -> Option<MediaHandle> {
    #[cfg(windows)]
    let (hwnd, win_window) = match win_smtc::HiddenWindow::spawn() {
        Some(w) => (Some(w.hwnd()), Some(w)),
        None => {
            tracing::info!("could not create hidden SMTC window; continuing without media keys");
            return None;
        }
    };

    #[cfg(not(windows))]
    let hwnd = None;

    let config = PlatformConfig {
        dbus_name: "ytm_tui",
        display_name: "ytm-tui",
        hwnd,
    };
    let mut controls = match MediaControls::new(config) {
        Ok(c) => c,
        Err(e) => {
            tracing::info!(error = ?e, "no media-control bus, continuing without media keys");
            return None;
        }
    };
    if let Err(e) = controls.attach(move |ev| {
        if let Some(cmd) = to_command_with_step(ev, seek_step_secs.load(Ordering::Relaxed)) {
            let _ = tx.send(cmd);
        }
    }) {
        tracing::info!(error = ?e, "could not attach media controls");
        return None;
    }
    tracing::info!("OS media controls attached");
    Some(MediaHandle {
        controls,
        #[cfg(windows)]
        _win_window: win_window,
    })
}

#[cfg(windows)]
mod win_smtc {
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::mpsc;
    use std::thread::JoinHandle;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, MSG,
        PostMessageW, PostQuitMessage, RegisterClassW, WM_CLOSE, WM_DESTROY, WNDCLASSW,
        WS_OVERLAPPED,
    };

    /// Invisible top-level Win32 window + dedicated message pump so `souvlaki`
    /// can register with Windows System Media Transport Controls (SMTC).
    pub struct HiddenWindow {
        hwnd: usize,
        thread: Option<JoinHandle<()>>,
    }

    impl HiddenWindow {
        pub fn spawn() -> Option<Self> {
            let (tx, rx) = mpsc::sync_channel::<Option<usize>>(1);
            let thread = std::thread::Builder::new()
                .name("ytm-smtc-win".into())
                .spawn(move || unsafe {
                    let hinstance = GetModuleHandleW(ptr::null());
                    let class_name: Vec<u16> = "ytm_tui_smtc_class\0".encode_utf16().collect();
                    let title: Vec<u16> = "ytm-tui\0".encode_utf16().collect();

                    let wc = WNDCLASSW {
                        style: 0,
                        lpfnWndProc: Some(wnd_proc),
                        cbClsExtra: 0,
                        cbWndExtra: 0,
                        hInstance: hinstance,
                        hIcon: ptr::null_mut(),
                        hCursor: ptr::null_mut(),
                        hbrBackground: ptr::null_mut(),
                        lpszMenuName: ptr::null(),
                        lpszClassName: class_name.as_ptr(),
                    };
                    // Class may already be registered in-process (e.g. unit tests); ignore error.
                    let _ = RegisterClassW(&wc);

                    let hwnd = CreateWindowExW(
                        0,
                        class_name.as_ptr(),
                        title.as_ptr(),
                        WS_OVERLAPPED,
                        0,
                        0,
                        0,
                        0,
                        ptr::null_mut(),
                        ptr::null_mut(),
                        hinstance,
                        ptr::null(),
                    );
                    if hwnd.is_null() {
                        let _ = tx.send(None);
                        return;
                    }
                    let _ = tx.send(Some(hwnd as usize));

                    let mut msg: MSG = std::mem::zeroed();
                    while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                        DispatchMessageW(&msg);
                    }
                })
                .ok()?;

            let hwnd = rx.recv().ok()??;
            Some(Self {
                hwnd,
                thread: Some(thread),
            })
        }

        pub fn hwnd(&self) -> *mut c_void {
            self.hwnd as *mut c_void
        }
    }

    impl Drop for HiddenWindow {
        fn drop(&mut self) {
            unsafe {
                let _ = PostMessageW(self.hwnd as HWND, WM_CLOSE, 0, 0);
            }
            if let Some(h) = self.thread.take() {
                let _ = h.join();
            }
        }
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe {
            match msg {
                WM_CLOSE => {
                    let _ = DestroyWindow(hwnd);
                    0
                }
                WM_DESTROY => {
                    PostQuitMessage(0);
                    0
                }
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_key_events_map_to_player_commands() {
        use souvlaki::MediaControlEvent as E;
        assert!(matches!(
            to_command(E::Toggle),
            Some(PlayerCommand::TogglePause)
        ));
        assert!(matches!(to_command(E::Play), Some(PlayerCommand::Resume)));
        assert!(matches!(to_command(E::Pause), Some(PlayerCommand::Pause)));
        assert!(matches!(to_command(E::Next), Some(PlayerCommand::Next)));
        assert!(matches!(
            to_command(E::Previous),
            Some(PlayerCommand::Previous)
        ));
        assert!(matches!(to_command(E::Stop), Some(PlayerCommand::Stop)));
    }

    #[test]
    fn unsupported_events_are_ignored_rather_than_mapped_wrongly() {
        use souvlaki::MediaControlEvent as E;
        assert!(to_command(E::Raise).is_none());
    }

    #[test]
    fn seeking_and_position_events_map_to_player_commands() {
        use souvlaki::{MediaControlEvent as E, MediaPosition, SeekDirection};
        use std::time::Duration;

        assert!(matches!(
            to_command(E::SetPosition(MediaPosition(Duration::from_secs(42)))),
            Some(PlayerCommand::SeekAbsolute(42))
        ));
        assert!(matches!(
            to_command(E::SeekBy(SeekDirection::Forward, Duration::from_secs(10))),
            Some(PlayerCommand::SeekRelative(10))
        ));
        assert!(matches!(
            to_command(E::SeekBy(SeekDirection::Backward, Duration::from_secs(10))),
            Some(PlayerCommand::SeekRelative(-10))
        ));
        assert!(matches!(
            to_command(E::Seek(SeekDirection::Forward)),
            Some(PlayerCommand::SeekRelative(5))
        ));
        assert!(matches!(
            to_command(E::Seek(SeekDirection::Backward)),
            Some(PlayerCommand::SeekRelative(-5))
        ));
    }

    #[test]
    fn metadata_is_empty_when_nothing_is_playing() {
        let s = ytm_tui::app::AppState::default();
        let m = metadata_of(&s);
        assert!(m.title.is_none());
    }

    #[test]
    fn metadata_carries_title_artist_and_duration() {
        let s = ytm_tui::app::AppState {
            now_playing: Some(ytm_core::Track::stub("v1", "Roygbiv")),
            duration: ytm_core::TrackDuration::from_secs(149),
            ..Default::default()
        };
        let m = metadata_of(&s);
        assert_eq!(m.title.as_deref(), Some("Roygbiv"));
        assert_eq!(m.duration.map(|d| d.as_secs()), Some(149));
    }

    #[test]
    fn metadata_falls_back_to_track_duration_if_appstate_duration_is_zero() {
        let mut track = ytm_core::Track::stub("v1", "Roygbiv");
        track.duration = ytm_core::TrackDuration::from_secs(173);
        let s = ytm_tui::app::AppState {
            now_playing: Some(track),
            duration: ytm_core::TrackDuration::from_secs(0),
            ..Default::default()
        };
        let m = metadata_of(&s);
        assert_eq!(m.duration.map(|d| d.as_secs()), Some(173));
    }

    #[test]
    fn playback_status_follows_our_own_state() {
        use ytm_player::player::PlaybackState as P;
        let at = |p: P| ytm_tui::app::AppState {
            playback: p,
            ..Default::default()
        };
        assert!(matches!(
            playback_of(&at(P::Playing)),
            MediaPlayback::Playing { .. }
        ));
        assert!(matches!(
            playback_of(&at(P::Paused)),
            MediaPlayback::Paused { .. }
        ));
        assert!(matches!(
            playback_of(&at(P::Stopped)),
            MediaPlayback::Stopped
        ));
        // Loading is resolving URL/buffering; report Paused so widgets keep metadata without drifting.
        assert!(matches!(
            playback_of(&at(P::Loading)),
            MediaPlayback::Paused { .. }
        ));
    }

    #[test]
    fn playback_status_carries_the_current_position() {
        let s = ytm_tui::app::AppState {
            playback: ytm_player::player::PlaybackState::Playing,
            position: ytm_core::TrackDuration::from_secs(42),
            ..Default::default()
        };
        match playback_of(&s) {
            MediaPlayback::Playing {
                progress: Some(souvlaki::MediaPosition(d)),
            } => assert_eq!(d.as_secs(), 42),
            other => panic!("expected a position, got {other:?}"),
        }
    }

    #[test]
    fn volume_from_the_bus_is_clamped_before_it_reaches_the_player() {
        // souvlaki documents SetVolume as "intended 0.0-1.0, other values also
        // accepted". A negative would wrap when cast to u8.
        use souvlaki::MediaControlEvent as E;
        assert!(matches!(
            to_command(E::SetVolume(0.5)),
            Some(PlayerCommand::SetVolume(50))
        ));
        assert!(matches!(
            to_command(E::SetVolume(4.0)),
            Some(PlayerCommand::SetVolume(100))
        ));
        assert!(matches!(
            to_command(E::SetVolume(-1.0)),
            Some(PlayerCommand::SetVolume(0))
        ));
    }

    #[test]
    fn metadata_includes_the_cover_url_when_the_track_has_one() {
        let s = ytm_tui::app::AppState {
            now_playing: Some(ytm_core::Track {
                thumbnail_url: Some("https://example.com/a.jpg".into()),
                ..ytm_core::Track::stub("v1", "T")
            }),
            ..Default::default()
        };
        assert_eq!(
            metadata_of(&s).cover_url.as_deref(),
            Some("https://example.com/a.jpg")
        );
    }

    #[test]
    fn metadata_joins_multiple_artists_the_way_the_ui_does() {
        let s = ytm_tui::app::AppState {
            now_playing: Some(ytm_core::Track {
                artists: vec!["Boards of Canada".into(), "Autechre".into()],
                ..ytm_core::Track::stub("v1", "T")
            }),
            ..Default::default()
        };
        assert_eq!(
            metadata_of(&s).artist.as_deref(),
            Some("Boards of Canada, Autechre")
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_smtc_attaches_and_drops_cleanly() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let handle = attach(tx);
        // Should never panic; on interactive Windows desktops SMTC attaches cleanly.
        if let Some(mut h) = handle {
            let s = ytm_tui::app::AppState::default();
            update(&mut h, &s);
        }
    }
}
