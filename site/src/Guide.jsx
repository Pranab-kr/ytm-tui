import { memo, useEffect, useRef, useState } from "react";
import { Icon } from "./Icons.jsx";
import { release, download, version } from "./release.js";

function Command({ children, id }) {
  const code = useRef(null);
  const reset = useRef();
  const [result, setResult] = useState("");
  useEffect(() => {
    const el = code.current;
    if (!window.ResizeObserver) return;
    const observer = new ResizeObserver(() => {
      el.tabIndex = el.scrollWidth > el.clientWidth ? 0 : -1;
    });
    observer.observe(el);
    return () => observer.disconnect();
  }, [children]);
  useEffect(() => () => clearTimeout(reset.current), []);
  async function copy() {
    let copied = false;
    try {
      await navigator.clipboard.writeText(children);
      copied = true;
    } catch {
      const range = document.createRange();
      range.selectNodeContents(code.current);
      const selection = window.getSelection();
      selection.removeAllRanges();
      selection.addRange(range);
      try {
        copied = document.execCommand("copy");
      } catch {
        /* Leave the text selected for manual copying. */
      }
      if (copied) selection.removeAllRanges();
    }
    setResult(copied ? "Copied" : "Selected for manual copy");
    clearTimeout(reset.current);
    reset.current = setTimeout(() => setResult(""), 1800);
  }
  return (
    <div className="command">
      <code id={id} ref={code}>
        {children}
      </code>
      <button aria-label="Copy command" onClick={copy}>
        <Icon name={result === "Copied" ? "tick" : "copy"} />
        <span role="status">{result}</span>
      </button>
    </div>
  );
}

export const Guide = memo(function Guide() {
  const [platform, setPlatform] = useState(() =>
    typeof window === "undefined"
      ? null
      : /Linux/.test(navigator.platform)
        ? "linux"
        : "windows",
  );
  const [fedora, setFedora] = useState(false);
  return (
    <div className="wrap details">
      <section id="install" aria-labelledby="install-title">
        <div className="summary">
          <p className="meta">
            <Icon name="terminal" />v{version} &nbsp;/&nbsp; x86-64
          </p>
          <h2 id="install-title">Installation</h2>
          <p>
            Choose your platform to get started. Audio playback is built in.
            You’ll need <a href="https://github.com/yt-dlp/yt-dlp">yt-dlp</a>{" "}
            for streaming and downloads.
          </p>
          <p className="check">
            Verify your download with{" "}
            <a href={download + "SHA256SUMS.txt"}>SHA256 checksums</a> or browse{" "}
            <a href={release}>all release files</a>.
          </p>
        </div>
        <div className={platform ? "setup guided" : "setup"}>
          <div
            className="platforms"
            role="group"
            aria-label="Installation platform"
            hidden={!platform}
          >
            <button
              aria-controls="windows"
              aria-pressed={platform === "windows"}
              onClick={() => setPlatform("windows")}
            >
              <Icon name="os-windows" />
              Windows
            </button>
            <button
              aria-controls="linux"
              aria-pressed={platform === "linux"}
              onClick={() => setPlatform("linux")}
            >
              <Icon name="terminal" />
              Linux
            </button>
            <button
              aria-controls="arch"
              aria-pressed={platform === "arch"}
              onClick={() => setPlatform("arch")}
            >
              <Icon name="os-arch" />
              Arch Linux
            </button>
            <button
              aria-controls="source"
              aria-pressed={platform === "source"}
              onClick={() => setPlatform("source")}
            >
              <Icon name="os-source" />
              From source
            </button>
          </div>
          <div
            className="instructions"
            id="windows"
            hidden={platform !== null && platform !== "windows"}
          >
            <h3>Windows</h3>
            <ol>
              <li>
                <h4>Install yt-dlp in PowerShell</h4>
                <Command>{"winget install yt-dlp.yt-dlp"}</Command>
              </li>
              <li>
                <h4>Download and run the installer</h4>
                <a
                  className="btn primary"
                  href={`${download}ytm-tui-v${version}-x86_64-windows-setup.exe`}
                >
                  <Icon name="download" />
                  Windows installer (.exe)
                </a>
                <p>
                  For a portable setup, extract the{" "}
                  <a href={`${download}ytm-tui-v${version}-x86_64-windows.zip`}>
                    Windows ZIP
                  </a>{" "}
                  and double-click <code>ytm-tui.exe</code>.
                </p>
              </li>
              <li>
                <h4>Open a new terminal after installation</h4>
                <Command>{"ytm-tui"}</Command>
              </li>
            </ol>
          </div>
          <div
            className="instructions"
            id="linux"
            hidden={platform !== null && platform !== "linux"}
          >
            <h3>Linux</h3>
            <ol>
              <li>
                <h4>Install yt-dlp</h4>
                <p>
                  Audio output uses ALSA. Install its runtime library if your
                  system lacks it.
                </p>
                <label hidden={!platform}>
                  Distribution{" "}
                  <select
                    className="dist"
                    onChange={(e) => setFedora(e.target.selectedIndex === 1)}
                  >
                    <option>Ubuntu / Debian</option>
                    <option>Fedora</option>
                  </select>
                </label>
                {!platform && (
                  <>
                    On Fedora, use <code>sudo dnf install yt-dlp</code>. On
                    Ubuntu or Debian, run the following command.
                  </>
                )}
                <Command id="dependency">
                  {fedora
                    ? "sudo dnf install yt-dlp"
                    : "sudo apt install yt-dlp"}
                </Command>
              </li>
              <li>
                <h4>Download and extract the player</h4>
                <p>
                  Use curl or download the{" "}
                  <a
                    href={`${download}ytm-tui-v${version}-x86_64-linux.tar.gz`}
                  >
                    Linux archive
                  </a>{" "}
                  directly and skip the first line.
                </p>
                <Command>{`curl -fLO ${download}ytm-tui-v${version}-x86_64-linux.tar.gz
tar -xzf ytm-tui-v${version}-x86_64-linux.tar.gz
install -Dm755 ytm-tui-v${version}-x86_64-linux/ytm-tui ~/.local/bin/ytm-tui`}</Command>
              </li>
              <li>
                <h4>Launch the player</h4>
                <Command>{"~/.local/bin/ytm-tui"}</Command>
                <p>
                  Add <code>~/.local/bin</code> to your <code>PATH</code> to run{" "}
                  <code>ytm-tui</code> from any folder.
                </p>
              </li>
            </ol>
          </div>
          <div
            className="instructions"
            id="arch"
            hidden={platform !== null && platform !== "arch"}
          >
            <h3>Arch Linux</h3>
            <ol>
              <li>
                <h4>Download the pacman package</h4>
                <p>
                  Save the{" "}
                  <a
                    href={`${download}ytm-tui-bin-${version}-1-x86_64.pkg.tar.zst`}
                  >
                    Arch package
                  </a>{" "}
                  directly or run this command.
                </p>
                <Command>{`curl -fLO ${download}ytm-tui-bin-${version}-1-x86_64.pkg.tar.zst`}</Command>
              </li>
              <li>
                <h4>Install with pacman</h4>
                <p>
                  Run this in the download folder. Pacman also installs{" "}
                  <code>yt-dlp</code> and <code>alsa-lib</code>.
                </p>
                <Command>{`sudo pacman -U ytm-tui-bin-${version}-1-x86_64.pkg.tar.zst`}</Command>
              </li>
              <li>
                <h4>Launch the player</h4>
                <Command>{"ytm-tui"}</Command>
              </li>
            </ol>
          </div>
          <div
            className="instructions"
            id="source"
            hidden={platform !== null && platform !== "source"}
          >
            <h3>From source</h3>
            <ol>
              <li>
                <h4>Prepare the build tools</h4>
                <p>
                  Install Git and{" "}
                  <a href="https://rustup.rs/">Rust via rustup</a>. On Windows
                  use the MSVC toolchain, Visual Studio C++ build tools and{" "}
                  <code>winget install yt-dlp.yt-dlp</code>.
                </p>
                <p>
                  Linux needs a C compiler, pkg-config and ALSA development
                  files. Use this command on Ubuntu or Debian.
                </p>
                <Command>
                  {
                    "sudo apt install git build-essential pkg-config libasound2-dev yt-dlp"
                  }
                </Command>
              </li>
              <li>
                <h4>Build the current source</h4>
                <Command>{`git clone https://github.com/Pranab-kr/ytm-tui.git
cd ytm-tui
cargo build --locked --release -p ytm-app`}</Command>
              </li>
              <li>
                <h4>Run the binary from the project folder</h4>
                <p>On Linux</p>
                <Command>{"./target/release/ytm-tui"}</Command>
                <p>In Windows PowerShell</p>
                <Command>{".\\target\\release\\ytm-tui.exe"}</Command>
              </li>
            </ol>
          </div>
          <div className="start">
            <h3>
              <Icon name="disc" />
              Play your first song
            </h3>
            <p>
              In guest mode, type a song name in Search. Choose a result with
              the arrow keys and press <kbd>Enter</kbd> to play.{" "}
              <a href="https://github.com/Pranab-kr/ytm-tui#2-sign-in">
                Sign in for your library
              </a>
              .
            </p>
            <p>
              The Adaptive theme uses colors from the cover and falls back to
              Neutral without artwork. Press <kbd>T</kbd> to toggle cover colors
              in the app or demo.
            </p>
          </div>
        </div>
      </section>
      <section id="shortcuts" aria-labelledby="shortcut-title">
        <div className="section-title">
          <h2 id="shortcut-title">Keyboard shortcuts</h2>
          <p>
            Press <kbd>?</kbd> in the app for{" "}
            <a href="https://github.com/Pranab-kr/ytm-tui#keybindings">
              all shortcuts
            </a>
            .
          </p>
        </div>
        <div className="shortcuts" id="features">
          <div>
            <h3>
              <Icon name="disc" />
              Playback
            </h3>
            <p>
              Start a track, skip ahead or jump back to the song that’s playing.
            </p>
            <dl>
              <div>
                <dt>Play or pause</dt>
                <dd>
                  <kbd>Space</kbd>
                </dd>
              </div>
              <div>
                <dt>Previous / next</dt>
                <dd>
                  <kbd>p</kbd> <kbd>n</kbd>
                </dd>
              </div>
              <div>
                <dt>Volume down / up</dt>
                <dd>
                  <kbd>−</kbd> <kbd>+</kbd>
                </dd>
              </div>
              <div>
                <dt>Current track</dt>
                <dd>
                  <kbd>c</kbd>
                </dd>
              </div>
            </dl>
          </div>
          <div>
            <h3>
              <Icon name="queue" />
              Queue &amp; downloads
            </h3>
            <p>Line up tracks or save them for your next trip offline.</p>
            <dl>
              <div>
                <dt>Search</dt>
                <dd>
                  <kbd>S</kbd>
                </dd>
              </div>
              <div>
                <dt>Add to queue</dt>
                <dd>
                  <kbd>a</kbd>
                </dd>
              </div>
              <div>
                <dt>Download track</dt>
                <dd>
                  <kbd>d</kbd>
                </dd>
              </div>
              <div>
                <dt>Queue / downloads</dt>
                <dd>
                  <kbd>7</kbd> <kbd>8</kbd>
                </dd>
              </div>
            </dl>
          </div>
          <div>
            <h3>
              <Icon name="contrast" />
              Lyrics &amp; themes
            </h3>
            <p>
              Click a synced lyric in the app to jump to that moment in the
              song.
            </p>
            <dl>
              <div>
                <dt>Show or hide lyrics</dt>
                <dd>
                  <kbd>y</kbd>
                </dd>
              </div>
              <div>
                <dt>Romanize lyrics</dt>
                <dd>
                  <kbd>Y</kbd>
                </dd>
              </div>
              <div>
                <dt>Cycle themes</dt>
                <dd>
                  <kbd>t</kbd>
                </dd>
              </div>
              <div>
                <dt>Cover colors</dt>
                <dd>
                  <kbd>T</kbd>
                </dd>
              </div>
            </dl>
          </div>
        </div>
      </section>
    </div>
  );
});
