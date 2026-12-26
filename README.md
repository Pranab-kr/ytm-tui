# ytm-tui

A keyboard-first YouTube Music player for **Windows and Linux**. Search for a song, queue an album, follow synced lyrics, and save tracks for offline playback.

[Download v0.4.1](https://github.com/Pranab-kr/ytm-tui/releases/tag/v0.4.1) · [Installation](#installation) · [Keybindings](#keybindings) · [Configuration](#configuration) · [Release notes](RELEASE_NOTES.md)

## Features

- **Listen as a guest** or sign in to browse Home, playlists, liked songs, albums and followed artists. Search by title, artist or lyric.
- **Follow the lyrics** in the side panel or a compact overlay. Click a synced line to jump to that part of the song. Press `y` to show or hide lyrics and `Y` to switch between the original script and an approximate pronunciation in Latin letters. Romanization runs locally and preserves timing.
- **Match the cover** with the default Adaptive theme. Without artwork it falls back to Neutral on dark terminals or Dawn on light ones. Press `T` for cover colors or `t` to cycle presets.
- **Control playback** with Vim keys, arrow keys, the mouse or system media controls through MPRIS on Linux and SMTC on Windows.
- **Keep the music going** with a built-in Rust audio engine, gapless preloading, volume normalization toward −14 LUFS and optional radio autoplay. Streams fill a bounded cache as you listen. Press `d` to keep a permanent download.
- **See album art** in Kitty, iTerm2 and Sixel-capable terminals, including supported versions of Windows Terminal. Other terminals use text blocks.

## Installation

Install [yt-dlp](https://github.com/yt-dlp/yt-dlp) for stream extraction and downloads. Keep it up to date if playback starts failing. Audio playback is built in. You can run the player without `mpv`.

### Windows

Install yt-dlp from PowerShell.

```powershell
winget install yt-dlp.yt-dlp
```

Run the [per-user installer](https://github.com/Pranab-kr/ytm-tui/releases/download/v0.4.1/ytm-tui-v0.4.1-x86_64-windows-setup.exe) and open a fresh terminal to run `ytm-tui`. For a portable setup, extract the [Windows ZIP](https://github.com/Pranab-kr/ytm-tui/releases/download/v0.4.1/ytm-tui-v0.4.1-x86_64-windows.zip) and run `ytm-tui.exe` directly.

### Arch Linux

Install the pacman package from GitHub Releases. It declares `yt-dlp` and `alsa-lib` as dependencies.

```bash
curl -fLO https://github.com/Pranab-kr/ytm-tui/releases/download/v0.4.1/ytm-tui-bin-0.4.1-1-x86_64.pkg.tar.zst
sudo pacman -U ytm-tui-bin-0.4.1-1-x86_64.pkg.tar.zst
```

### Other Linux distributions

Install yt-dlp with `sudo apt install yt-dlp` on Debian or Ubuntu, or `sudo dnf install yt-dlp` on Fedora. The player uses ALSA for audio output.

```bash
curl -fLO https://github.com/Pranab-kr/ytm-tui/releases/download/v0.4.1/ytm-tui-v0.4.1-x86_64-linux.tar.gz
tar -xzf ytm-tui-v0.4.1-x86_64-linux.tar.gz
install -Dm755 ytm-tui-v0.4.1-x86_64-linux/ytm-tui ~/.local/bin/ytm-tui
```

Make sure `~/.local/bin` is on your `PATH`. All four release downloads are for x86-64. You can compare their SHA-256 hashes against `SHA256SUMS.txt` on the [release page](https://github.com/Pranab-kr/ytm-tui/releases/tag/v0.4.1).

### Build from source

Install Rust with rustup. The repository pins the toolchain in [rust-toolchain.toml](rust-toolchain.toml). On Debian or Ubuntu, install `build-essential pkg-config libasound2-dev`. On Windows, use the MSVC toolchain with the Visual Studio C++ build tools.

```bash
git clone https://github.com/Pranab-kr/ytm-tui.git
cd ytm-tui
cargo build --locked --release -p ytm-app
```

Run `target/release/ytm-tui` on Linux or `target\release\ytm-tui.exe` on Windows.

## Getting started

### 1. Guest mode

Launch `ytm-tui` without signing in to use guest mode. From Search, press `Shift+Tab` to search public artists, or press `5` outside a text field. Type a name, select an artist and press `Enter` to open their tracks. Press `S` to search for another artist. Home, Playlists, Fav, Albums and your followed artists require sign-in.

### 2. Sign in

For access to your library, save your YouTube Music session cookie on your own machine. **Treat this file like a password.** Keep it private and out of screenshots, logs and commits.

1. Run `ytm-tui config` to create or open your configuration file.
2. Sign in at [music.youtube.com](https://music.youtube.com) in a private browser window. Open Developer Tools → Network and reload with `Ctrl+Shift+R`.
3. Select a request to `music.youtube.com`. Under Request Headers, copy the full value of `Cookie`, including `SAPISID`. Save the value as a single line in `cookies.txt` next to your config. Omit the `Cookie:` prefix.
4. Close the private window without signing out. In your config, edit the existing `[auth]` section to point to that file. Use your actual path on Windows if your profile is elsewhere.

```toml
[auth]
kind = "cookie"
cookie_file = "~/.config/ytm-tui/cookies.txt"  # Linux
# On Windows, replace the line above with the following line, without the #.
# cookie_file = "~/AppData/Roaming/ytm-tui/config/cookies.txt"
```

Run `ytm-tui playlists` to check that your library is available. If your session expires, repeat the export.

### 3. Offline mode

Without a connection the app opens with cached lists, covers and downloaded songs. Search, uncached playlists and library refreshes need a connection. Restart the app when the connection returns.

## Keybindings

Press `?` in the app to see your current shortcuts. Use `←` and `→` to change help pages and `Esc` to close.

<details>
<summary><strong>Show all default keybindings</strong></summary>

### Navigation

| Key | Action |
| --- | --- |
| `j` / `k` or `↓` / `↑` | Move down or up |
| `h` / `l` or `←` / `→` | Go back or open the selected item |
| `Enter` | Play a track or open an item |
| `1` to `8` | Home, Playlists, Fav, Albums, Artists, Search, Queue, Downloads |
| `Tab` / `Shift+Tab` | Next or previous tab |
| `g` / `G` | Jump to the first or last row |
| `Ctrl+D` / `Ctrl+U` | Move half a page down or up |
| `zz` | Center the selected row |
| `c` | Jump to the playing track |
| `L` | Reload the current view |
| `q` / `Ctrl+C` | Quit |

### Playback

| Key | Action |
| --- | --- |
| `Space` | Play or pause |
| `n` / `p` | Next or previous track |
| `f` / `b` | Seek forward or backward |
| `+` / `-` | Volume up or down |
| `m` | Mute or unmute |
| `s` | Toggle shuffle |
| `r` | Cycle repeat between off, track and all |

### Queue, selection and library

| Key | Action |
| --- | --- |
| `u` | Open the queue |
| `a` | Add the selected tracks or playlist to the queue |
| `e` | Play next |
| `d` | Download the selected tracks, playlist or album |
| `v` | Mark or unmark a track |
| `V` | Start a range selection, then expand it with `j` or `k` |
| `Esc` | Cancel selection or clear the filter |
| `A` | Add marked tracks to a playlist |
| `N` / `R` / `D` | Create, rename or delete a playlist |
| `J` / `K` | Move a track down or up in the queue |
| `x` | Remove a track from the queue or playlist |
| `C` | Clear the queue |

### Search and filter

| Key | Action |
| --- | --- |
| `/` | Filter the current list locally |
| `S` | Search online by title, artist or lyric. In Artists, search for artists |
| `Ctrl+W` | Delete the previous word |
| `Ctrl+←` / `Ctrl+→` | Move by word |
| `Ctrl+A` / `Ctrl+E` | Move to the beginning or end of the line |

### Lyrics, appearance and settings

| Key | Action |
| --- | --- |
| `y` | Show or hide the lyrics panel or overlay |
| `Y` | Switch between romanized and original lyrics |
| `t` | Cycle themes |
| `T` | Toggle cover colors |
| `,` | Open the configuration file |
| `?` | Open or close keyboard help |

</details>

## Offline music and downloads

Press `d` on a track, selection, playlist or album to save it, then open Downloads with `8`. The player uses the saved audio even when you select the song from a remote playlist or a search. Running `ytm-tui cache clear` clears metadata and cover art while keeping downloaded songs and the audio cache.

## Configuration

Run `ytm-tui config` or press `,` in the player to open the [documented configuration](config.example.toml). Use `ytm-tui config --no-edit` to create the file or add commented examples of missing options without opening an editor. Existing preferences are preserved.

- Linux uses `~/.config/ytm-tui/config.toml` by default.
- Windows uses `%APPDATA%\ytm-tui\config\config.toml`.

To enable the new defaults in an older config, edit the existing `[ui]` section.

```toml
[ui]
theme = "adaptive"
lyrics = true
romanize_lyrics = true
```

Adaptive follows the playing track’s cover even when `album_art = false`, keeping the previous song’s colors until the next cover loads. Without artwork it falls back to Neutral on dark terminals or Dawn on light ones. Use `theme = "auto"` for that light/dark choice on every track, or choose a preset such as `neutral`, `tokyonight`, `nord`, `gruvbox`, `dracula` or `paper`. A custom `theme_file` takes priority. Set `romanize_lyrics = false` to start with the original script.

Coming from `v0.1.x`? That release read `~/.config/ytm-cli`. Move it once with `mv ~/.config/ytm-cli ~/.config/ytm-tui`, otherwise the app starts signed out.

## Development

Run the same checks as CI before packaging.

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets --workspace -- -D warnings
cargo test --locked --workspace
```

[The release workflow](.github/workflows/release.yml) builds the Linux archive, Arch package, Windows portable ZIP and installer. A manual run builds artifacts by default. Select **publish** on `main` to create a version tag and release after both builds and checksum verification pass. Pushing a matching `v*` tag also starts a release. Update [the release notes](RELEASE_NOTES.md) before publishing.

### Landing page

The [landing page](https://pranab-kr.github.io/ytm-tui/) uses React and Vite. The interactive demo plays original instrumental loops locally with sample lyrics. To develop the site with Node.js 22.12+ and npm, run the following commands.

```bash
cd site
npm ci
npm run dev
```

Edit the React components in [site/src](site/src) and static assets in [site/public](site/public). For releases, update the version in [site/src/release.js](site/src/release.js). Run `npm run build` from `site/` to regenerate [docs](docs), then `npm run preview` to check the production build. Commit both `site/` and the generated `docs/` changes. GitHub Pages publishes `/docs` from `main` after merge.

## Terms of service and privacy

This unofficial client uses YouTube Music’s web API and yt-dlp. Use it in accordance with the service’s terms and only download music you have permission to save. Artwork is fetched from cover URLs. Lyrics lookups send track metadata to [LRCLIB](https://lrclib.net/). Romanization runs on your device. The app has no analytics service.

Released under the [MIT license](LICENSE). Bundled dependencies have [third-party notices](THIRD_PARTY_NOTICES.txt).
