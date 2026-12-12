#!/usr/bin/env bash
# Build a release tarball for GitHub Releases.
#
# Produces dist/ytm-tui-<version>-<arch>-<os>.tar.gz holding the binary, the
# README, the example config, and a checksum. Run the gate first — a release
# built from a red tree is worse than no release.
#
#   ./scripts/release.sh              # build the tarball
#   ./scripts/release.sh --publish    # also create the GitHub release (needs gh)
set -euo pipefail
cd "$(dirname "$0")/.."

VERSION=$(grep -m1 '^version' crates/ytm-app/Cargo.toml | cut -d'"' -f2)
ARCH=$(uname -m)
OS=$(uname -s | tr '[:upper:]' '[:lower:]')
NAME="ytm-tui-v${VERSION}-${ARCH}-${OS}"

echo "==> gate"
./scripts/check.sh

echo "==> building release"
cargo build --release --locked

echo "==> packaging ${NAME}"
rm -rf "dist/${NAME}"
mkdir -p "dist/${NAME}"
cp target/release/ytm-tui "dist/${NAME}/"
cp README.md config.example.toml LICENSE THIRD_PARTY_NOTICES.txt "dist/${NAME}/"
# Pure-Rust audio engine: only yt-dlp is required at runtime.
cat > "dist/${NAME}/INSTALL.txt" <<'TXT'
ytm-tui — YouTube Music in your terminal

Audio playback is built in. Press ? for shortcuts, y for lyrics and T for cover colors.

Runtime requirement (not bundled):
  yt-dlp         stream resolution — keep it current, YouTube breaks it often

  Arch:    sudo pacman -S yt-dlp
  Debian:  sudo apt install yt-dlp
  macOS:   brew install yt-dlp
  Windows: winget install yt-dlp.yt-dlp

Install:
  cp ytm-tui ~/.local/bin/          # or anywhere on your PATH
  ytm-tui config                    # create example config and edit
  ytm-tui playlists                 # check auth without the TUI
  ytm-tui                           # go

Start as a guest or follow "Sign in" in README.md for your library.
TXT

tar -czf "dist/${NAME}.tar.gz" -C dist "${NAME}"
rm -rf "dist/${NAME}"
(cd dist && sha256sum "${NAME}.tar.gz" > "${NAME}.tar.gz.sha256")

# Arch users install the pacman package, not the tarball: pacman then owns the
# files and can remove them again. It repackages exactly what was just built,
# so SRCDEST points at dist/ instead of letting makepkg re-download the asset
# that does not exist on GitHub yet.
echo "==> building the pacman package"
ROOT="$PWD"
./scripts/aur-sync.sh --version "$VERSION"
(cd packaging/aur &&
  PACKAGER="Pranab-kr <pranabm406@gmail.com>" \
  PKGDEST="${ROOT}/dist" SRCDEST="${ROOT}/dist" \
  makepkg -f -C --noconfirm)
PKG="ytm-tui-bin-${VERSION}-1-x86_64.pkg.tar.zst"
(cd dist && sha256sum "$PKG" > "${PKG}.sha256")

echo
echo "built: dist/${NAME}.tar.gz"
du -h "dist/${NAME}.tar.gz" | cut -f1
cat "dist/${NAME}.tar.gz.sha256"
echo "built: dist/${PKG}"
du -h "dist/${PKG}" | cut -f1
cat "dist/${PKG}.sha256"

if [[ "${1:-}" == "--publish" ]]; then
  command -v gh >/dev/null || { echo "gh CLI not installed"; exit 1; }
  git remote get-url origin >/dev/null 2>&1 || { echo "no git remote 'origin'"; exit 1; }
  echo "==> creating GitHub release v${VERSION}"
  NOTES_FILE="${2:-}"
  if [[ -n "${NOTES_FILE}" && -f "${NOTES_FILE}" ]]; then
    gh release create "v${VERSION}" \
      "dist/${NAME}.tar.gz" "dist/${NAME}.tar.gz.sha256" \
      "dist/${PKG}" "dist/${PKG}.sha256" \
      --title "ytm-tui v${VERSION}" \
      --notes-file "${NOTES_FILE}"
  else
    gh release create "v${VERSION}" \
      "dist/${NAME}.tar.gz" "dist/${NAME}.tar.gz.sha256" \
      "dist/${PKG}" "dist/${PKG}.sha256" \
      --title "ytm-tui v${VERSION}" \
      --notes "See README.md. Pure-Rust audio engine; requires only yt-dlp at runtime."
  fi
fi
