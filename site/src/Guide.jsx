import { useState, useEffect } from "react";
import {
  Terminal,
  Copy,
  Check,
  Download,
  Code2,
  ListMusic,
  Disc3,
  Palette,
  ArrowUpRight,
} from "lucide-react";
import { Arch, Windows } from "./Icons";
import { repo, version, release, download } from "./release";
import "./guide.css";

function Command({ children }) {
  const [message, setMessage] = useState("");
  useEffect(() => {
    if (!message) return;
    const id = setTimeout(() => setMessage(""), 2300);
    return () => clearTimeout(id);
  }, [message]);
  async function copy() {
    try {
      await navigator.clipboard.writeText(children);
      setMessage("Copied");
    } catch {
      setMessage("Select the command and copy manually");
    }
  }
  return (
    <div className="command">
      <code>{children}</code>
      <button onClick={copy} aria-label="Copy command" title="Copy command">
        {message === "Copied" ? <Check /> : <Copy />}
      </button>
      <span role="status">{message}</span>
    </div>
  );
}

const windows = "ytm-tui-v" + version + "-x86_64-windows";
const linux = "ytm-tui-v" + version + "-x86_64-linux";
const arch = "ytm-tui-bin-" + version + "-1-x86_64.pkg.tar.zst";
const platforms = {
  Windows,
  Linux: Terminal,
  "Arch Linux": Arch,
  "From source": Code2,
};

function Steps({ platform }) {
  const [distro, setDistro] = useState("apt");
  switch (platform) {
    case "Windows":
      return (
        <>
          <li>
            Install yt-dlp in PowerShell
            <Command>winget install yt-dlp.yt-dlp</Command>
          </li>
          <li>
            Download and run the installer
            <a
              className="button primary"
              href={download + windows + "-setup.exe"}
            >
              <Download />
              Windows installer (.exe)
            </a>
            <p>
              For a portable setup, extract the{" "}
              <a href={download + windows + ".zip"}>Windows ZIP</a> and run{" "}
              <code>ytm-tui.exe</code>.
            </p>
          </li>
          <li>
            Open a new terminal and run<Command>ytm-tui</Command>
          </li>
        </>
      );
    case "Linux":
      return (
        <>
          <li>
            Install yt-dlp on{" "}
            <select
              aria-label="Linux distribution"
              value={distro}
              onChange={(e) => setDistro(e.target.value)}
            >
              <option value="apt">Ubuntu / Debian</option>
              <option value="dnf">Fedora</option>
            </select>
            <Command>{"sudo " + distro + " install yt-dlp"}</Command>
            <p>Audio output requires the ALSA runtime library.</p>
          </li>
          <li>
            Download and extract the{" "}
            <a href={download + linux + ".tar.gz"}>Linux archive</a>
            <Command>{`curl -fLO ${download}${linux}.tar.gz
tar -xzf ${linux}.tar.gz
install -Dm755 ${linux}/ytm-tui ~/.local/bin/ytm-tui`}</Command>
          </li>
          <li>
            Launch the player<Command>~/.local/bin/ytm-tui</Command>
            <p>
              Add <code>~/.local/bin</code> to your <code>PATH</code> to run{" "}
              <code>ytm-tui</code> from any folder.
            </p>
          </li>
        </>
      );
    case "Arch Linux":
      return (
        <>
          <li>
            Download the <a href={download + arch}>Arch package</a>
            <Command>{"curl -fLO " + download + arch}</Command>
          </li>
          <li>
            Install with pacman<Command>{"sudo pacman -U " + arch}</Command>
            <p>Pacman also installs yt-dlp and alsa-lib.</p>
          </li>
          <li>
            Launch the player<Command>ytm-tui</Command>
          </li>
        </>
      );
    case "From source":
      return (
        <>
          <li>
            Install Git, yt-dlp and{" "}
            <a href="https://rustup.rs/">Rust via rustup</a>
            <p>
              On Windows, use MSVC with the Visual Studio C++ build tools and
              run <code>winget install yt-dlp.yt-dlp</code>. On Ubuntu or
              Debian, install the build dependencies below.
            </p>
            <Command>
              sudo apt install git build-essential pkg-config libasound2-dev
              yt-dlp
            </Command>
          </li>
          <li>
            Build from source
            <Command>{`git clone ${repo}.git
cd ytm-tui
cargo build --locked --release -p ytm-app`}</Command>
          </li>
          <li>
            Run the binary on Linux<Command>./target/release/ytm-tui</Command>or
            in Windows PowerShell
            <Command>{String.raw`.\target\release\ytm-tui.exe`}</Command>
          </li>
        </>
      );
  }
}

export function Install() {
  const [platform, setPlatform] = useState("Windows");
  return (
    <section className="wrap guide" id="install">
      <div>
        <span className="meta">v{version} / x86-64</span>
        <h2>Install ytm-tui</h2>
        <p>
          Audio playback is built in. You’ll need{" "}
          <a href="https://github.com/yt-dlp/yt-dlp">yt-dlp</a> for streaming
          and downloads.
        </p>
        <div className="resources">
          <a href={release}>
            All release files <ArrowUpRight />
          </a>
          <a href={download + "SHA256SUMS.txt"}>
            SHA256 checksums <ArrowUpRight />
          </a>
        </div>
      </div>
      <div className="setup">
        <div
          className="platforms"
          role="group"
          aria-label="Installation platform"
        >
          {Object.entries(platforms).map(([name, Icon]) => (
            <button
              key={name}
              aria-pressed={name === platform}
              onClick={() => setPlatform(name)}
            >
              <Icon />
              {name}
            </button>
          ))}
        </div>
        <ol>
          <Steps platform={platform} />
        </ol>
        <div className="first">
          <h3>Play your first song</h3>
          <p>
            Search as a guest, choose a track with the arrow keys and press{" "}
            <kbd>Enter</kbd> to play.{" "}
            <a href={repo + "#2-sign-in"}>Sign in for your library</a>.
          </p>
        </div>
      </div>
    </section>
  );
}

const shortcuts = [
  [
    Disc3,
    "Playback",
    {
      "Play or pause": ["Space"],
      "Previous / next": ["p", "n"],
      "Volume down / up": ["−", "+"],
      "Current track": ["c"],
    },
  ],
  [
    ListMusic,
    "Queue & downloads",
    {
      Search: ["S"],
      "Add to queue": ["a"],
      "Download track": ["d"],
      "Queue / downloads": ["7", "8"],
    },
  ],
  [
    Palette,
    "Lyrics & themes",
    {
      "Show or hide lyrics": ["y"],
      "Romanize lyrics": ["Y"],
      "Cycle themes": ["t"],
      "Cover colors": ["T"],
    },
  ],
];
export function Shortcuts() {
  return (
    <section id="shortcuts" className="wrap guide">
      <div>
        <h2>Keyboard shortcuts</h2>
        <p>
          Press <kbd>?</kbd> in the app for{" "}
          <a href={repo + "#keybindings"}>all shortcuts</a>.
        </p>
      </div>
      <div id="features">
        {shortcuts.map(([Icon, title, keys]) => (
          <div key={title}>
            <h3>
              <Icon />
              {title}
            </h3>
            <dl>
              {Object.entries(keys).map(([name, buttons]) => (
                <div key={name}>
                  <dt>{name}</dt>
                  <dd>
                    {buttons.map((key) => (
                      <kbd key={key}>{key}</kbd>
                    ))}
                  </dd>
                </div>
              ))}
            </dl>
          </div>
        ))}
      </div>
    </section>
  );
}
