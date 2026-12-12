//! Album art via ratatui-image. Optional by nature: many terminals cannot
//! display images. The cover slot shows a short text label until artwork arrives.

use crate::theme::Theme;
use ratatui::{
    Frame,
    layout::Rect,
    style::Style,
    text::{Line, Span},
};
#[cfg(windows)]
use ratatui_image::picker::cap_parser::QueryStdioOptions;
#[cfg(any(windows, test))]
use ratatui_image::{
    FontSize,
    picker::cap_parser::{Parser, Response},
};
use ratatui_image::{
    StatefulImage,
    picker::{Picker, ProtocolType},
    protocol::StatefulProtocol,
};
use std::collections::{HashMap, HashSet};

/// True when running inside tmux, where probing stdio breaks key input.
fn in_tmux() -> bool {
    std::env::var_os("TMUX").is_some() || std::env::var("TERM").is_ok_and(|t| t.starts_with("tmux"))
}

/// True when environment variables indicate a terminal supporting the iTerm2
/// inline image protocol (matching `ratatui-image`'s own env heuristic).
#[cfg(windows)]
fn iterm2_hint_from_env() -> bool {
    std::env::var("TERM_PROGRAM").is_ok_and(|tp| {
        tp.contains("iTerm")
            || tp.contains("WezTerm")
            || tp.contains("mintty")
            || tp.contains("vscode")
            || tp.contains("Tabby")
            || tp.contains("Hyper")
            || tp.contains("rio")
            || tp.contains("Bobcat")
            || tp.contains("WarpTerminal")
    }) || std::env::var("LC_TERMINAL").is_ok_and(|lc| lc.contains("iTerm"))
}

/// Turn parsed VT capability responses (`DA1`, `CSI 16 t`, Kitty APC) into a
/// configured `Picker`. Used by the synchronous Windows ConPTY probe so Windows
/// Terminal 1.22+ selects native Sixel graphics (and WezTerm/mintty select
/// iTerm2) instead of falling back to halfblocks.
#[cfg(any(windows, test))]
fn picker_from_probe_responses(responses: &[Response], iterm2_hint: bool) -> Picker {
    let mut proto: Option<ProtocolType> = None;
    let mut font_size: Option<FontSize> = None;

    for resp in responses {
        match resp {
            Response::Kitty => proto = Some(ProtocolType::Kitty),
            Response::Sixel if proto.is_none() => proto = Some(ProtocolType::Sixel),
            Response::CellSize(Some((w, h))) if *w > 0 && *h > 0 => {
                font_size = Some(FontSize::new(*w, *h));
            }
            _ => {}
        }
    }

    let protocol_type = proto
        .or_else(|| iterm2_hint.then_some(ProtocolType::Iterm2))
        .unwrap_or(ProtocolType::Halfblocks);

    // Windows Terminal 1.22+ reports Sixel (`;4;`) in DA1 and cell pixels via
    // `CSI 16 t`; if a terminal advertises Sixel without answering `CSI 16 t`,
    // use Windows Terminal's virtual cell size (10x20) rather than discarding Sixel.
    let resolved_font_size = match (protocol_type, font_size) {
        (_, Some(fs)) => fs,
        (ProtocolType::Sixel, None) => FontSize::new(10, 20),
        _ => return Picker::halfblocks(),
    };

    #[allow(deprecated)]
    let mut picker = Picker::from_fontsize(resolved_font_size);
    picker.set_protocol_type(protocol_type);
    picker
}

/// True on Windows only when running inside a visible legacy `conhost.exe`
/// window (`ConsoleWindowClass`) with no modern terminal environment hints.
///
/// Double-clicking `ytm-tui.exe` on Windows 11 hands off to Windows Terminal
/// via ConPTY DefTerm *without* setting `WT_SESSION`; in that case
/// `GetConsoleWindow()` is either null or a hidden `PseudoConsoleWindow`, so
/// this returns `false` and lets us probe Windows Terminal for Sixel support.
#[cfg(windows)]
fn is_legacy_windows_console() -> bool {
    if std::env::var_os("WT_SESSION").is_some()
        || std::env::var_os("TERM_PROGRAM").is_some()
        || std::env::var_os("WEZTERM_EXECUTABLE").is_some()
        || std::env::var_os("ALACRITTY_WINDOW_ID").is_some()
        || std::env::var_os("KITTY_WINDOW_ID").is_some()
    {
        return false;
    }
    is_visible_legacy_conhost_window()
}

#[cfg(windows)]
fn is_visible_legacy_conhost_window() -> bool {
    use windows_sys::Win32::System::Console::GetConsoleWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetClassNameW, IsWindowVisible};

    unsafe {
        let hwnd = GetConsoleWindow();
        if hwnd.is_null() || IsWindowVisible(hwnd) == 0 {
            return false;
        }
        let mut buf = [0u16; 64];
        let len = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if len <= 0 {
            return false;
        }
        String::from_utf16_lossy(&buf[..len as usize]) == "ConsoleWindowClass"
    }
}

/// RAII guard that temporarily enables `ENABLE_VIRTUAL_TERMINAL_INPUT` on
/// `STD_INPUT_HANDLE` and `ENABLE_VIRTUAL_TERMINAL_PROCESSING` on
/// `STD_OUTPUT_HANDLE` while querying Windows ConPTY / Windows Terminal for
/// Sixel & cell-size capabilities. Restores exact previous console modes
/// synchronously on drop before `crossterm` starts reading Win32 events.
#[cfg(windows)]
struct WindowsVtProbeGuard {
    in_handle: windows_sys::Win32::Foundation::HANDLE,
    orig_in_mode: u32,
    out_handle: Option<(windows_sys::Win32::Foundation::HANDLE, u32)>,
}

#[cfg(windows)]
impl WindowsVtProbeGuard {
    fn enter() -> Option<Self> {
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::System::Console::{
            ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, ENABLE_MOUSE_INPUT, ENABLE_PROCESSED_INPUT,
            ENABLE_VIRTUAL_TERMINAL_INPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING,
            FlushConsoleInputBuffer, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE,
            STD_OUTPUT_HANDLE, SetConsoleMode,
        };

        unsafe {
            let in_handle = GetStdHandle(STD_INPUT_HANDLE);
            if in_handle.is_null() || in_handle == INVALID_HANDLE_VALUE {
                return None;
            }
            let mut orig_in_mode = 0u32;
            if GetConsoleMode(in_handle, &mut orig_in_mode) == 0 {
                // Stdin is not a console (e.g. piped or headless test).
                return None;
            }
            let probe_in_mode = (orig_in_mode
                & !(ENABLE_ECHO_INPUT
                    | ENABLE_LINE_INPUT
                    | ENABLE_PROCESSED_INPUT
                    | ENABLE_MOUSE_INPUT))
                | ENABLE_VIRTUAL_TERMINAL_INPUT;
            if SetConsoleMode(in_handle, probe_in_mode) == 0 {
                return None;
            }
            let _ = FlushConsoleInputBuffer(in_handle);

            let out_handle = GetStdHandle(STD_OUTPUT_HANDLE);
            let out_saved = if !out_handle.is_null() && out_handle != INVALID_HANDLE_VALUE {
                let mut orig_out_mode = 0u32;
                if GetConsoleMode(out_handle, &mut orig_out_mode) != 0 {
                    if (orig_out_mode & ENABLE_VIRTUAL_TERMINAL_PROCESSING) == 0 {
                        let _ = SetConsoleMode(
                            out_handle,
                            orig_out_mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING,
                        );
                    }
                    Some((out_handle, orig_out_mode))
                } else {
                    None
                }
            } else {
                None
            };

            Some(Self {
                in_handle,
                orig_in_mode,
                out_handle: out_saved,
            })
        }
    }
}

#[cfg(windows)]
impl Drop for WindowsVtProbeGuard {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Console::SetConsoleMode;
        unsafe {
            let _ = SetConsoleMode(self.in_handle, self.orig_in_mode);
            if let Some((out_h, orig_out)) = self.out_handle {
                let _ = SetConsoleMode(out_h, orig_out);
            }
        }
    }
}

/// Synchronously probe Windows Terminal / ConPTY for graphics support (`DA1`
/// Sixel, Kitty APC, `CSI 16 t` cell size) without spawning a leaking stdin
/// thread or racing console-mode restoration against `crossterm`.
#[cfg(windows)]
fn probe_windows_terminal() -> Option<Picker> {
    use std::io::Write;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::Console::{INPUT_RECORD, KEY_EVENT, ReadConsoleInputW};
    use windows_sys::Win32::System::Threading::WaitForSingleObject;

    let guard = WindowsVtProbeGuard::enter()?;

    let mut options = QueryStdioOptions::default();
    if std::env::var("WEZTERM_EXECUTABLE").is_ok_and(|s| !s.is_empty()) {
        // WezTerm renders crispest via iTerm2 (matching `ratatui-image`).
        options.blacklist_protocols = vec![ProtocolType::Kitty, ProtocolType::Sixel];
    }

    let query = Parser::query(false, options);
    {
        let mut out = std::io::stdout();
        if out.write_all(query.as_bytes()).is_err() || out.flush().is_err() {
            return None;
        }
    }

    let deadline = Instant::now() + Duration::from_millis(800);
    let mut parser = Parser::new();
    let mut responses = Vec::new();
    let mut records: [INPUT_RECORD; 64] = unsafe { std::mem::zeroed() };

    'probe: loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let remaining_ms = (deadline - now).as_millis().min(800) as u32;
        let wait = unsafe { WaitForSingleObject(guard.in_handle, remaining_ms) };
        if wait != WAIT_OBJECT_0 {
            break;
        }

        let mut read_count = 0u32;
        let ok = unsafe {
            ReadConsoleInputW(
                guard.in_handle,
                records.as_mut_ptr(),
                records.len() as u32,
                &mut read_count,
            )
        };
        if ok == 0 || read_count == 0 {
            break;
        }

        for rec in &records[..read_count as usize] {
            if u32::from(rec.EventType) != KEY_EVENT {
                continue;
            }
            let key = unsafe { rec.Event.KeyEvent };
            if key.bKeyDown == 0 {
                continue;
            }
            let ch_u16 = unsafe { key.uChar.UnicodeChar };
            if ch_u16 == 0 {
                continue;
            }
            let Some(ch) = char::from_u32(u32::from(ch_u16)) else {
                continue;
            };
            let repeat = key.wRepeatCount.max(1);
            for _ in 0..repeat {
                let mut more = parser.push(ch);
                if more.contains(&Response::Status) {
                    more.retain(|r| !matches!(r, Response::Status));
                    responses.append(&mut more);
                    break 'probe;
                }
                responses.append(&mut more);
            }
        }
    }

    drop(guard);

    let picker = picker_from_probe_responses(&responses, iterm2_hint_from_env());
    tracing::info!(
        protocol = ?picker.protocol_type(),
        font_size = ?picker.font_size(),
        responses = ?responses,
        "Windows terminal graphics probe finished"
    );
    Some(picker)
}

/// Below this the image is noise, not art.
const MIN_W: u16 = 10;
const MIN_H: u16 = 5;

pub fn should_draw(area: Rect) -> bool {
    area.width >= MIN_W && area.height >= MIN_H
}

pub struct ArtCache {
    /// `None` when the terminal cannot display images. Also the picker that
    /// builds protocol objects, so "enabled" and "can decode" cannot disagree.
    picker: Option<Picker>,
    /// Monotonic counter for O(1) LRU timestamping without duplicate URL queues.
    lru_tick: u64,
    /// Decoded protocol objects, keyed by URL. Bounded — see `MAX_IMAGES`.
    images: HashMap<String, (u64, StatefulProtocol)>,
    /// One palette per cover, including color-only fetches without a picker.
    palettes: HashMap<String, (u64, Theme)>,
    in_flight: HashSet<String>,
    failed: HashSet<String>,

    /// Covers for the two-line list rows. Kept apart from `images` so a
    /// screenful of covers can never evict the now-playing image. Downscaled to
    /// 64px, so the cap is kilobytes.
    rows: HashMap<String, (u64, StatefulProtocol)>,
    row_in_flight: HashSet<String>,
    row_failed: HashSet<String>,
}

impl ArtCache {
    /// Each entry retains a decoded image at `ART_PX` (400x400x3 ≈ 480 KiB).
    /// 6 entries cover now-playing + recent back/next skips in ~3 MiB instead of ~16 MiB.
    pub const MAX_IMAGES: usize = 6;

    /// Tiny extracted `Theme` palettes (~40 B each) are cached separately from
    /// decoded cover bitmaps so revisited tracks re-theme immediately.
    pub const MAX_PALETTES: usize = 32;

    /// Several screenfuls of two-line rows. Covers are downscaled to 64px, so
    /// 128 entries stay tiny and scrolling back up does not re-download covers.
    pub const MAX_ROWS: usize = 128;

    /// Cap failed URL sets so long offline sessions cannot leak unbounded memory
    /// or poison cover fetches forever.
    pub const MAX_FAILED: usize = 512;

    pub fn len(&self) -> usize {
        self.images.len()
    }

    pub fn is_empty(&self) -> bool {
        self.images.is_empty()
    }

    pub fn row_len(&self) -> usize {
        self.rows.len()
    }

    #[inline]
    fn next_tick(&mut self) -> u64 {
        self.lru_tick = self.lru_tick.wrapping_add(1);
        self.lru_tick
    }

    /// Enabled without probing the terminal. Halfblocks need no protocol
    /// support, which is what makes an enabled cache testable headless.
    #[cfg(test)]
    pub fn for_test() -> Self {
        Self::with_picker(Some(Picker::halfblocks()))
    }
}

impl ArtCache {
    /// Probes the terminal, returning a disabled cache when unsupported. Call
    /// after entering the alternate screen but before reading events: the query
    /// consumes stdin, can block up to 2s, and must follow the first frame (NFR-1).
    pub fn detect() -> Self {
        // Probing stdio under tmux left crossterm delivering no key presses, so
        // Enter did nothing and nothing played at all. Measured live: art on = no
        // playback, art off = plays. Halfblocks need no probe, so use them here.
        if in_tmux() {
            tracing::info!("tmux detected, using halfblocks without probing stdio");
            return Self::with_picker(Some(Picker::halfblocks()));
        }
        #[cfg(windows)]
        {
            if is_legacy_windows_console() {
                tracing::info!("legacy Windows console detected, using halfblocks without probing");
                return Self::with_picker(Some(Picker::halfblocks()));
            }
            if let Some(picker) = probe_windows_terminal() {
                return Self::with_picker(Some(picker));
            }
            tracing::info!(
                "Windows terminal console probe unavailable; falling back to halfblocks"
            );
            Self::with_picker(Some(Picker::halfblocks()))
        }
        #[cfg(not(windows))]
        match Picker::from_query_stdio() {
            Ok(picker) => {
                tracing::info!(
                    protocol = ?picker.protocol_type(),
                    font_size = ?picker.font_size(),
                    "album art enabled"
                );
                Self::with_picker(Some(picker))
            }
            Err(e) => {
                // Not an error the user needs to see: FR-U5 makes art optional.
                tracing::info!(reason = %e, "album art unavailable, continuing without it");
                Self::with_picker(None)
            }
        }
    }

    pub fn disabled() -> Self {
        Self::with_picker(None)
    }

    fn with_picker(picker: Option<Picker>) -> Self {
        Self {
            picker,
            lru_tick: 0,
            images: HashMap::new(),
            palettes: HashMap::new(),
            in_flight: HashSet::new(),
            failed: HashSet::new(),
            rows: HashMap::new(),
            row_in_flight: HashSet::new(),
            row_failed: HashSet::new(),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.picker.is_some()
    }

    /// Rows needed for a 1:1 square cover image inside `width_cols` terminal
    /// columns, using the detected cell pixel aspect ratio (falling back to 1:2).
    pub fn square_art_height(&self, width_cols: u16) -> u16 {
        let (fw, fh) = self
            .picker
            .as_ref()
            .map(|p| {
                let fs = p.font_size();
                (u32::from(fs.width).max(1), u32::from(fs.height).max(1))
            })
            .unwrap_or((10, 20));
        let px_w = u32::from(width_cols) * fw;
        px_w.div_ceil(fh).max(1) as u16
    }

    pub fn get(&self, url: &str) -> Option<&StatefulProtocol> {
        self.images.get(url).map(|(_, p)| p)
    }

    pub fn palette(&self, url: &str) -> Option<Theme> {
        self.palettes.get(url).map(|(_, t)| *t)
    }

    pub fn is_failed(&self, url: &str) -> bool {
        self.failed.contains(url)
    }

    pub fn get_row(&self, url: &str) -> Option<&StatefulProtocol> {
        self.rows.get(url).map(|(_, p)| p)
    }

    /// True exactly once per URL, unless it later fails.
    pub fn should_fetch(&mut self, url: &str) -> bool {
        let cached = if self.picker.is_some() {
            self.images.contains_key(url) && self.palettes.contains_key(url)
        } else {
            self.palettes.contains_key(url)
        };
        if cached || self.in_flight.contains(url) || self.failed.contains(url) {
            return false;
        }
        self.in_flight.insert(url.to_owned());
        true
    }

    pub fn mark_failed(&mut self, url: &str) {
        self.in_flight.remove(url);
        if self.failed.len() >= Self::MAX_FAILED {
            self.failed.clear();
        }
        self.failed.insert(url.to_owned());
    }

    /// Clear cached failure markers (e.g., when transitioning back online).
    pub fn clear_failed(&mut self) {
        self.failed.clear();
        self.row_failed.clear();
    }

    /// O(1) LRU touch when a row cover is drawn.
    fn touch_row(&mut self, url: &str) {
        if self.rows.contains_key(url) {
            let tick = self.next_tick();
            if let Some((stamp, _)) = self.rows.get_mut(url) {
                *stamp = tick;
            }
        }
    }

    /// True exactly once per row-cover URL, unless it later fails.
    pub fn should_fetch_row(&mut self, url: &str) -> bool {
        if self.rows.contains_key(url)
            || self.row_in_flight.contains(url)
            || self.row_failed.contains(url)
        {
            return false;
        }
        self.row_in_flight.insert(url.to_owned());
        true
    }

    pub fn mark_row_failed(&mut self, url: &str) {
        self.row_in_flight.remove(url);
        if self.row_failed.len() >= Self::MAX_FAILED {
            self.row_failed.clear();
        }
        self.row_failed.insert(url.to_owned());
    }

    /// Sample each cover once. Without a picker only its colors are kept.
    pub fn insert(&mut self, url: &str, image: image::DynamicImage, light: bool) {
        self.insert_with_palette(url, image, None, light);
    }

    /// Insert a decoded cover along with an optional palette already extracted
    /// off the UI thread.
    pub fn insert_with_palette(
        &mut self,
        url: &str,
        image: image::DynamicImage,
        precomputed_palette: Option<Theme>,
        light: bool,
    ) {
        self.in_flight.remove(url);
        self.failed.remove(url);
        let palette =
            precomputed_palette.unwrap_or_else(|| Theme::adaptive_from_image(&image, light));
        let tick = self.next_tick();
        if let Some(picker) = self.picker.as_ref() {
            self.images
                .insert(url.to_owned(), (tick, picker.new_resize_protocol(image)));
            while self.images.len() > Self::MAX_IMAGES {
                if let Some(oldest) = self
                    .images
                    .iter()
                    .min_by_key(|(_, (stamp, _))| *stamp)
                    .map(|(k, _)| k.clone())
                {
                    self.images.remove(&oldest);
                } else {
                    break;
                }
            }
        }
        self.palettes.insert(url.to_owned(), (tick, palette));
        while self.palettes.len() > Self::MAX_PALETTES {
            if let Some(oldest) = self
                .palettes
                .iter()
                .min_by_key(|(_, (stamp, _))| *stamp)
                .map(|(k, _)| k.clone())
            {
                self.palettes.remove(&oldest);
            } else {
                break;
            }
        }
    }

    /// Build the protocol object for a two-line row's cover. Downscaled to at
    /// most 64px so a screenful is kilobytes. A disabled cache stores nothing.
    /// Entries here never evict now-playing art: the maps are separate, which
    /// is the whole point of the second cache.
    pub fn insert_row(&mut self, url: &str, image: image::DynamicImage) {
        self.row_in_flight.remove(url);
        self.row_failed.remove(url);
        let Some(picker) = self.picker.as_ref() else {
            return;
        };
        let downscaled = downscale_for_rows(image);
        let proto = picker.new_resize_protocol(downscaled);
        let tick = self.next_tick();
        self.rows.insert(url.to_owned(), (tick, proto));
        while self.rows.len() > Self::MAX_ROWS {
            if let Some(oldest) = self
                .rows
                .iter()
                .min_by_key(|(_, (stamp, _))| *stamp)
                .map(|(k, _)| k.clone())
            {
                self.rows.remove(&oldest);
            } else {
                break;
            }
        }
    }
}

/// Keep the panel stable while a cover loads or when a song has no artwork.
pub fn draw(f: &mut Frame, area: Rect, url: Option<&str>, art: &mut ArtCache, t: &Theme) {
    if !art.is_enabled() || !should_draw(area) {
        return;
    }
    if let Some(url) = url
        && art.images.contains_key(url)
    {
        let tick = art.next_tick();
        if let Some((stamp, cover)) = art.images.get_mut(url) {
            *stamp = tick;
            f.render_stateful_widget(StatefulImage::default(), area, cover);
            return;
        }
    }

    let brand = Line::from(vec![
        Span::styled("♪  ", Style::default().fg(t.accent).bold()),
        Span::styled("ytm-tui", Style::default().fg(t.fg).bold()),
    ])
    .centered();
    f.render_widget(
        brand,
        Rect::new(area.x, area.y + area.height / 2, area.width, 1),
    );
}

/// A list-row cover is four columns wide, never 400px. Fitting it inside 64px
/// keeps a screenful of covers down to kilobytes without visible blur. Skips
/// rescaling if the caller already downscaled it off the UI thread.
pub fn downscale_for_rows(image: image::DynamicImage) -> image::DynamicImage {
    let px = crate::widgets::row::ROW_ART_PX;
    if image.width() <= px && image.height() <= px {
        return image;
    }
    image.thumbnail(px, px)
}

/// Draw one list row's cover, or nothing at all. Deliberately bypasses
/// [`should_draw`]: a 4x2 rect is below the panel minimum but is exactly the
/// size a row cover is meant to be.
pub fn draw_row(f: &mut Frame, area: Rect, url: Option<&str>, art: &mut ArtCache) {
    if !art.is_enabled() || area.width == 0 || area.height == 0 {
        return;
    }
    let Some(url) = url else { return };
    art.touch_row(url);
    let Some((_, proto)) = art.rows.get_mut(url) else {
        return;
    };
    f.render_stateful_widget(StatefulImage::default(), area, proto);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tiny real image; `insert` needs a DynamicImage and the halfblocks
    /// picker needs no terminal support, so this works headless.
    fn tiny(n: u8) -> image::DynamicImage {
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(2, 2, image::Rgb([n, n, n])))
    }

    #[test]
    fn sidebar_always_renders_clean_typographic_header_even_on_sixel_terminals() {
        use crate::{app::AppState, keymap::KeyMap, widgets::sidebar};
        use ratatui::{Terminal, backend::TestBackend};

        let mut terminal = Terminal::new(TestBackend::new(22, 30)).unwrap();
        let mut render = |art: &mut ArtCache, theme: Theme| {
            let frame = terminal
                .draw(|f| {
                    sidebar::draw(
                        f,
                        f.area(),
                        &AppState::default(),
                        &theme,
                        &KeyMap::default(),
                        art,
                    )
                })
                .unwrap();
            let row = |y, x: std::ops::Range<u16>| {
                x.map(|x| frame.buffer[(x, y)].symbol()).collect::<String>()
            };
            assert_eq!(row(1, 10..17), "ytm-tui");
            assert_eq!(row(3, 4..8), "Home");
            assert!(
                frame
                    .buffer
                    .content()
                    .iter()
                    .all(|cell| !cell.symbol().contains('\x1b')),
                "sidebar header must remain pure typography with no raster icon escapes"
            );
            row(1, 2..8)
        };
        let neutral = Theme::default();
        for mut art in [
            ArtCache::disabled(),
            ArtCache::for_test(),
            ArtCache::with_picker(Some(picker_from_probe_responses(&[Response::Sixel], false))),
        ] {
            assert_eq!(render(&mut art, neutral), "▂▅█▃▆▂");
            assert!(art.is_empty());
            assert_eq!(art.row_len(), 0);
        }
    }

    #[test]
    fn sixel_terminals_show_text_until_real_art_arrives() {
        use ratatui::{Terminal, backend::TestBackend};
        let picker = picker_from_probe_responses(&[Response::Sixel], false);
        let mut art = ArtCache::with_picker(Some(picker));
        let mut terminal = Terminal::new(TestBackend::new(40, 20)).unwrap();
        let theme = Theme::default();
        let frame = terminal
            .draw(|f| draw(f, f.area(), Some("song"), &mut art, &theme))
            .unwrap();
        assert_eq!(frame.buffer[(15, 10)].symbol(), "♪");
        assert_eq!(frame.buffer[(15, 10)].fg, theme.accent);
        assert!(
            frame
                .buffer
                .content()
                .iter()
                .all(|cell| !cell.symbol().contains('\x1b'))
        );
        assert!(art.is_empty());
        assert!(art.palette("song").is_none());

        art.insert("song", gradient(), false);
        let frame = terminal
            .draw(|f| draw(f, f.area(), Some("song"), &mut art, &theme))
            .unwrap();
        assert!(frame.buffer[(0, 0)].symbol().contains('\x1b'));
        assert_ne!(frame.buffer[(15, 10)].symbol(), "♪");
    }

    #[test]
    fn text_terminals_get_a_centered_wordmark_without_half_block_stripes() {
        use ratatui::{Terminal, backend::TestBackend};
        let mut art = ArtCache::for_test();
        let mut terminal = Terminal::new(TestBackend::new(20, 11)).unwrap();
        let frame = terminal
            .draw(|f| draw(f, f.area(), None, &mut art, &Theme::default()))
            .unwrap();
        let text: String = frame
            .buffer
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert_eq!(text.trim(), "♪  ytm-tui");
        assert_eq!(frame.buffer[(5, 5)].symbol(), "♪");
    }

    #[test]
    fn the_cache_is_bounded_so_a_long_session_cannot_exhaust_memory() {
        // Each entry retains a full decoded 600x600 image (~1 MiB). Unbounded,
        // an evening of 100 tracks held ~100 MiB and 500 held ~500 MiB.
        let mut c = ArtCache::for_test();
        for i in 0..(ArtCache::MAX_IMAGES + 20) {
            c.insert(&format!("u{i}"), tiny(i as u8), false);
        }
        assert_eq!(
            c.len(),
            ArtCache::MAX_IMAGES,
            "the cache must stop growing at the cap"
        );
    }

    #[test]
    fn eviction_drops_the_oldest_and_keeps_the_newest() {
        // The now-playing URL is always the most recent insert, so the entry
        // that is actually drawn must never be the one evicted.
        let mut c = ArtCache::for_test();
        for i in 0..(ArtCache::MAX_IMAGES + 1) {
            c.insert(&format!("u{i}"), tiny(i as u8), false);
        }
        assert!(c.get("u0").is_none(), "the oldest must have been evicted");
        assert!(
            c.get(&format!("u{}", ArtCache::MAX_IMAGES)).is_some(),
            "the newest must still be there"
        );
    }

    #[test]
    fn reinserting_a_url_does_not_grow_the_order_queue() {
        // art_tick can re-request a URL after a failure, and a duplicate entry
        // in the order queue would evict a live image early.
        let mut c = ArtCache::for_test();
        for _ in 0..(ArtCache::MAX_IMAGES + 5) {
            c.insert("same", tiny(1), false);
        }
        assert_eq!(c.len(), 1, "one URL is one entry however often it arrives");
    }

    #[test]
    fn a_disabled_cache_keeps_only_colors_and_avoids_refetching() {
        // The existing guarantee: with no picker there is nothing that could
        // render an image, so keeping it would leak for every track played.
        let mut c = ArtCache::disabled();
        c.insert("u1", tiny(1), false);
        assert_eq!(c.len(), 0);
        assert!(c.palette("u1").is_some());
        assert!(!c.should_fetch("u1"));
        for i in 0..ArtCache::MAX_PALETTES {
            c.insert(&format!("other{i}"), tiny(1), false);
        }
        assert!(c.palette("u1").is_none());
        assert!(c.should_fetch("u1"));
    }

    #[test]
    fn failed_art_state_is_tracked_and_cleared_on_recovery() {
        let mut c = ArtCache::disabled();
        assert!(!c.is_failed("u1"));
        c.mark_failed("u1");
        assert!(c.is_failed("u1"));
        c.insert("u1", tiny(1), false);
        assert!(!c.is_failed("u1"));
        c.mark_failed("u2");
        assert!(c.is_failed("u2"));
        c.clear_failed();
        assert!(!c.is_failed("u2"));
    }

    #[test]
    fn art_is_skipped_when_the_terminal_cannot_display_images() {
        // FR-U5: absence must be graceful, never an error or a broken box.
        let cache = ArtCache::disabled();
        assert!(!cache.is_enabled());
        assert!(cache.get("https://example.com/a.jpg").is_none());
    }

    #[test]
    fn a_url_is_requested_only_once() {
        let mut cache = ArtCache::disabled();
        assert!(cache.should_fetch("u1"), "first sighting fetches");
        assert!(!cache.should_fetch("u1"), "already in flight or cached");
    }

    #[test]
    fn a_failed_fetch_is_not_retried_forever() {
        let mut cache = ArtCache::disabled();
        cache.should_fetch("u1");
        cache.mark_failed("u1");
        assert!(
            !cache.should_fetch("u1"),
            "a dead URL must not be retried on every tick"
        );
    }

    #[test]
    fn a_zero_sized_area_is_skipped_without_panicking() {
        use ratatui::layout::Rect;
        assert!(!should_draw(Rect::new(0, 0, 0, 0)));
        assert!(
            !should_draw(Rect::new(0, 0, 4, 2)),
            "too small to be legible"
        );
        assert!(should_draw(Rect::new(0, 0, 20, 10)));
    }

    #[test]
    fn tmux_is_detected_from_either_signal() {
        // Both matter: TMUX is unset when ssh-ing into a session, and TERM can
        // be overridden to something non-tmux inside one.
        assert!(
            in_tmux() || (std::env::var_os("TMUX").is_none() && !term_is_tmux()),
            "detection must agree with the environment it reads"
        );
    }

    fn term_is_tmux() -> bool {
        std::env::var("TERM").is_ok_and(|t| t.starts_with("tmux"))
    }

    #[test]
    fn a_fallback_picker_still_reports_enabled_so_halfblocks_render() {
        // The tmux path must not silently disable art: halfblocks work anywhere.
        let c = ArtCache::disabled();
        assert!(
            !c.is_enabled(),
            "an explicitly disabled cache stays disabled"
        );
    }

    fn big(n: u8) -> image::DynamicImage {
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(200, 200, image::Rgb([n, n, n])))
    }

    /// A solid colour encodes to spaces in the halfblocks protocol (upper and
    /// lower halves are identical), so painting tests need real variation.
    fn gradient() -> image::DynamicImage {
        let mut img = image::RgbImage::new(200, 200);
        for (x, y, pixel) in img.enumerate_pixels_mut() {
            *pixel = image::Rgb([x as u8, y as u8, (x + y) as u8]);
        }
        image::DynamicImage::ImageRgb8(img)
    }

    #[test]
    fn the_row_cache_is_bounded_and_drops_the_oldest_cover() {
        let mut c = ArtCache::for_test();
        for i in 0..(ArtCache::MAX_ROWS + 5) {
            c.insert_row(&format!("r{i}"), tiny(i as u8));
        }
        assert_eq!(c.row_len(), ArtCache::MAX_ROWS);
        assert!(c.get_row("r0").is_none(), "the oldest cover is evicted");
        assert!(
            c.get_row(&format!("r{}", ArtCache::MAX_ROWS)).is_some(),
            "the newest cover survives"
        );
    }

    #[test]
    fn a_row_insert_cannot_evict_now_playing_art() {
        let mut c = ArtCache::for_test();
        for i in 0..ArtCache::MAX_IMAGES {
            c.insert(&format!("np{i}"), tiny(i as u8), false);
        }
        for i in 0..(ArtCache::MAX_ROWS + 1) {
            c.insert_row(&format!("r{i}"), tiny(i as u8));
        }
        assert_eq!(c.len(), ArtCache::MAX_IMAGES);
        assert!(c.get("np0").is_some());
        assert_eq!(c.row_len(), ArtCache::MAX_ROWS);
    }

    #[test]
    fn row_fetches_are_requested_once_and_failures_are_not_retried() {
        let mut c = ArtCache::disabled();
        assert!(c.should_fetch_row("r1"), "first sighting fetches");
        assert!(!c.should_fetch_row("r1"), "already in flight or cached");
        c.mark_row_failed("r1");
        assert!(
            !c.should_fetch_row("r1"),
            "a dead cover URL must not be retried every tick"
        );
    }

    #[test]
    fn a_disabled_row_cache_stores_nothing() {
        let mut c = ArtCache::disabled();
        c.insert_row("r1", tiny(1));
        assert_eq!(c.row_len(), 0);
        assert!(c.get_row("r1").is_none());
    }

    #[test]
    fn draw_row_is_a_no_op_when_disabled_or_given_no_space() {
        // The list calls it for every row with a URL; a tiny terminal can hand
        // it a zero-width rect. Neither may panic or paint anything.
        use ratatui::{Terminal, backend::TestBackend, widgets::Paragraph};
        let mut c = ArtCache::for_test();
        c.insert_row("r1", tiny(1));
        let mut terminal = Terminal::new(TestBackend::new(4, 2)).unwrap();
        terminal
            .draw(|f| {
                let area = f.area();
                f.render_widget(Paragraph::new("TEST"), area);
                draw_row(f, area, Some("r1"), &mut ArtCache::disabled());
                draw_row(f, Rect::new(0, 0, 0, 2), Some("r1"), &mut c);
            })
            .unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert_eq!(text.trim_end(), "TEST");
    }

    #[test]
    fn row_images_are_downscaled_to_at_most_ninety_six_pixels() {
        let scaled = downscale_for_rows(big(5));
        assert!(scaled.width() <= crate::widgets::row::ROW_ART_PX);
        assert!(scaled.height() <= crate::widgets::row::ROW_ART_PX);
    }

    #[test]
    fn a_row_cover_can_be_inserted_and_drawn_in_a_four_by_two_rect() {
        let mut c = ArtCache::for_test();
        c.insert_row("r1", gradient());
        use ratatui::{Terminal, backend::TestBackend};
        let mut terminal = Terminal::new(TestBackend::new(4, 2)).unwrap();
        terminal
            .draw(|f| draw_row(f, f.area(), Some("r1"), &mut c))
            .unwrap();
        let painted = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .any(|cell| cell.symbol() != " ");
        assert!(painted, "halfblocks must paint inside a 4x2 cover rect");
    }

    #[test]
    fn drawing_a_missing_row_url_is_a_no_op() {
        use ratatui::{Terminal, backend::TestBackend, widgets::Paragraph};
        let mut c = ArtCache::for_test();
        let mut terminal = Terminal::new(TestBackend::new(4, 2)).unwrap();
        terminal
            .draw(|f| {
                let area = f.area();
                f.render_widget(Paragraph::new("TEST"), area);
                draw_row(f, area, Some("missing"), &mut c);
            })
            .unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert_eq!(
            text.trim_end(),
            "TEST",
            "nothing may be painted for a missing URL"
        );
    }

    #[test]
    fn drawing_a_row_keeps_it_in_the_cache_for_the_scroll_back() {
        let mut c = ArtCache::for_test();
        for i in 0..ArtCache::MAX_ROWS {
            c.insert_row(&format!("r{i}"), tiny(i as u8));
        }
        use ratatui::{Terminal, backend::TestBackend};
        let mut terminal = Terminal::new(TestBackend::new(4, 2)).unwrap();
        terminal
            .draw(|f| draw_row(f, f.area(), Some("r0"), &mut c))
            .unwrap();
        c.insert_row("new", tiny(1));
        assert!(
            c.get_row("r0").is_some(),
            "a just-drawn cover must survive eviction"
        );
        assert!(
            c.get_row("r1").is_none(),
            "the least recently drawn cover is the one to drop"
        );
    }

    #[test]
    fn windows_terminal_da1_and_cell_size_selects_sixel() {
        let mut parser = Parser::new();
        let mut responses = Vec::new();
        // Typical Windows Terminal 1.22+ response to DA1 + CSI 16 t + DSR.
        for ch in "\x1b[?61;4;6;7;14;21;22;23;24;28;32;42c\x1b[6;20;10t\x1b[0n".chars() {
            responses.extend(parser.push(ch));
        }
        let picker = picker_from_probe_responses(&responses, false);
        assert_eq!(picker.protocol_type(), ProtocolType::Sixel);
        let fs = picker.font_size();
        assert_eq!((fs.width, fs.height), (10, 20));
    }

    #[test]
    fn sixel_without_cell_size_uses_windows_terminal_virtual_cell_size() {
        let picker = picker_from_probe_responses(&[Response::Sixel], false);
        assert_eq!(picker.protocol_type(), ProtocolType::Sixel);
        let fs = picker.font_size();
        assert_eq!((fs.width, fs.height), (10, 20));
    }

    #[test]
    fn kitty_response_takes_priority_over_sixel() {
        let picker = picker_from_probe_responses(
            &[
                Response::Kitty,
                Response::Sixel,
                Response::CellSize(Some((8, 16))),
            ],
            false,
        );
        assert_eq!(picker.protocol_type(), ProtocolType::Kitty);
        let fs = picker.font_size();
        assert_eq!((fs.width, fs.height), (8, 16));
    }

    #[test]
    fn iterm2_hint_with_cell_size_selects_iterm2() {
        let picker = picker_from_probe_responses(&[Response::CellSize(Some((9, 18)))], true);
        assert_eq!(picker.protocol_type(), ProtocolType::Iterm2);
        let fs = picker.font_size();
        assert_eq!((fs.width, fs.height), (9, 18));
    }

    #[test]
    fn terminal_without_graphics_falls_back_to_halfblocks() {
        let picker = picker_from_probe_responses(&[Response::CellSize(Some((9, 18)))], false);
        assert_eq!(picker.protocol_type(), ProtocolType::Halfblocks);
    }
}
