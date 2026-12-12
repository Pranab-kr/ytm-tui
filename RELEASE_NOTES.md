## ytm-tui v0.4.0

Windows and Linux now share a built-in audio engine. This release adds synced lyrics, colors drawn from the playing track, and a redesigned terminal interface.

### What’s new

- **Native playback** uses Symphonia and CPAL. The player caches music as it streams, preloads the next track for gapless playback and normalizes volume toward −14 LUFS. Autoplay can continue with YouTube Music radio.
- **Native Windows support** includes a per-user installer, portable ZIP, new application icon, media controls and terminal artwork.
- **Adaptive themes** sample the current cover, including pale and grayscale artwork. Press `T` to toggle cover colors and `t` to cycle presets.
- **Synced lyrics** follow playback in a side panel or compact overlay. Press `y` to show or hide them. Press `Y` to switch between the original script and an approximate pronunciation in Latin letters. Conversion runs locally.
- **Guest artist search** is available from Artists. Press `5` outside a text field or `Shift+Tab` from Search.
- **Keyboard help** groups shortcuts by task. Press `?` to open it and use the arrow keys to change pages. Status messages stay clear of the lyrics, and repeated updates replace older messages.
- **Documentation** includes a collapsible shortcut reference and a standalone interactive demo in `docs/index.html`.

### Install or upgrade

Choose the **Windows installer** or **portable ZIP**, the **Linux tarball** or the **Arch pacman package**. All builds target x86-64. Use `SHA256SUMS.txt` to check a download.

Keep `yt-dlp` installed for stream extraction and downloads. The player no longer requires `mpv`. Your existing settings take priority. To use the new defaults, set `theme = "adaptive"`, `lyrics = true` and `romanize_lyrics = true` in the existing `[ui]` section. Run `ytm-tui config` to edit it.

[Installation guide](https://github.com/Pranab-kr/ytm-tui/blob/v0.4.0/README.md#installation) · [Changes since v0.3.2](https://github.com/Pranab-kr/ytm-tui/compare/v0.3.2...v0.4.0)
