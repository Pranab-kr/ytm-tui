import {
  useEffect,
  useEffectEvent,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { Icon, Logo } from "./Icons.jsx";
import { tracks, clock, palettes } from "./tracks.js";
import { makeThumbnail } from "./artwork.js";
import { Cover } from "./Record.jsx";

const themes = [
  "Neutral",
  "Tokyo Night",
  "Gruvbox",
  "Nord",
  "Dracula",
  "Adaptive",
  "Dawn",
  "Paper",
];

function Sidebar() {
  return (
    <div className="rail" aria-hidden="true">
      <div className="shell-brand">
        <Logo />
        ytm-tui
      </div>
      <div className="rail-item" data-key="1">
        <Icon name="home" />
        Home
      </div>
      <h4>Library</h4>
      <div className="rail-item" data-key="2">
        <Icon name="list" />
        Playlists
      </div>
      <div className="rail-item" data-key="3">
        <Icon name="heart" />
        Fav
      </div>
      <div className="rail-item" data-key="4">
        <Icon name="disc" />
        Albums
      </div>
      <div className="rail-item" data-key="5">
        <Icon name="person" />
        Artists
      </div>
      <h4>Player</h4>
      <div className="rail-item" data-key="6">
        <Icon name="search" />
        Search
      </div>
      <div className="rail-item current" data-key="7">
        <Icon name="queue" />
        Queue
      </div>
      <div className="rail-item" data-key="8">
        <Icon name="download" />
        Downloads
      </div>
    </div>
  );
}
function Titlebar({ theme, setTheme }) {
  return (
    <div className="titlebar">
      <div className="window-buttons" aria-hidden="true">
        <i></i>
        <i></i>
        <i></i>
      </div>
      <span>
        <Icon name="terminal" />
        ytm-tui — live demo
      </span>
      <label className="theme-picker">
        <Icon name="contrast" />
        <select
          id="theme"
          aria-label="Demo theme"
          value={theme}
          onChange={(e) => setTheme(e.target.value)}
        >
          {themes.map((name) => (
            <option key={name}>{name}</option>
          ))}
        </select>
        <Icon name="chevron" />
      </label>
    </div>
  );
}

function Spectrum({ analyser }) {
  const spectrum = useRef();
  useEffect(() => {
    const reduced = matchMedia("(prefers-reduced-motion: reduce)");
    const bars = spectrum.current.children;
    const bins = new Uint8Array(bars.length);
    const root = document.documentElement;
    function update() {
      const live = analyser && !reduced.matches;
      if (live) {
        analyser.getByteFrequencyData(bins);
        const bass = (bins[1] + bins[2] + bins[3]) / 765;
        root.style.setProperty("--amplitude", 0.76 + bass * 0.65);
      } else root.style.removeProperty("--amplitude");
      bins.forEach((value, i) => {
        const h =
          2 +
          Math.round(
            live
              ? (21 * value) / 255
              : 12 * Math.sin(i * 7) ** 2 * Math.sin(i * 0.42) ** 2,
          );
        bars[i].setAttribute("height", h);
        bars[i].setAttribute("y", 12 - h / 2);
      });
    }
    update();
    const timer = analyser && setInterval(update, 100);
    return () => {
      clearInterval(timer);
      root.style.removeProperty("--amplitude");
    };
  }, [analyser]);
  return (
    <svg ref={spectrum} id="spectrum" viewBox="0 0 110 24" aria-hidden="true">
      {Array.from({ length: 28 }, (_, i) => (
        <rect key={i} x={4 * i} width="2" />
      ))}
    </svg>
  );
}

function Queue({ player }) {
  const { index, play, toggle, analyser } = player;
  const [thumbnails] = useState(() => tracks.map((_, i) => makeThumbnail(i)));
  const list = useRef(null);
  useLayoutEffect(() => {
    const el = list.current;
    if (el.scrollHeight <= el.clientHeight) return;
    const row = el.children[index];
    el.scrollTop = Math.max(
      row.offsetTop + row.offsetHeight - el.clientHeight,
      Math.min(el.scrollTop, row.offsetTop),
    );
  }, [index]);
  return (
    <div className="queue">
      <div className="queue-title">
        <strong>Queue</strong>
        <span className="counter">{tracks.length} tracks</span>
        <Spectrum analyser={analyser} />
      </div>
      <div className="table-head" aria-hidden="true">
        <span>#</span>
        <span>Track</span>
        <span>Album</span>
        <span>Time</span>
      </div>
      <div ref={list} id="songs" role="group" aria-label="Select a demo track">
        {tracks.map(({ title, artist, album, duration }, i) => (
          <button
            className="track"
            key={title}
            aria-pressed={index === i}
            onClick={() => (index === i ? toggle() : play(i, 0))}
          >
            <span className="num">{i === index ? "▶" : i + 1}</span>
            <span className="song">
              <img alt="" src={thumbnails[i]} />
              <span>
                <b>{title}</b>
                <small>{artist}</small>
              </span>
            </span>
            <span className="album">{album}</span>
            <span className="length">{clock(duration)}</span>
          </button>
        ))}
      </div>
    </div>
  );
}

function Visuals({ player, visible, toggle }) {
  const { index, track, position } = player;
  const words = track.lyrics;
  const line = Math.floor(position / 4) % words.length;
  const verb = visible ? "Hide" : "Show";
  return (
    <div className="visuals">
      <Cover index={index} />
      <div>
        <button
          className="lyric-title"
          aria-expanded={visible}
          aria-controls="verse"
          onClick={toggle}
        >
          Lyrics <small>· synced</small>
          <span data-verb={verb}>[y] {verb}</span>
        </button>
        <div id="verse" hidden={!visible}>
          {[-1, 0, 1].map((delta) => (
            <span
              key={index + "-" + line + "-" + delta}
              className={!delta ? "now" : undefined}
            >
              {words[(line + delta + words.length) % words.length]}
            </span>
          ))}
        </div>
      </div>
    </div>
  );
}

function Deck({ player }) {
  const { track, playing, toggle, skip, position, seek } = player;
  return (
    <div className="deck">
      <div className="transport">
        <div className="playing">
          <strong id="state">{playing ? "PLAYING" : "PAUSED"}</strong>
          <span id="trackname" aria-live="polite">
            {track.title} — {track.artist}
          </span>
        </div>
        <div className="player-actions">
          <button
            id="prev"
            aria-label="Previous track"
            onClick={() => skip(-1)}
          >
            <svg className="icon" style={{ transform: "rotate(180deg)" }}>
              <use href="#next" />
            </svg>
          </button>
          <button
            id="play"
            aria-label={playing ? "Pause demo" : "Play demo"}
            onClick={toggle}
          >
            <Icon name={playing ? "pause" : "start"} />
          </button>
          <button
            id="next-track"
            aria-label="Next track"
            onClick={() => skip(1)}
          >
            <Icon name="next" />
          </button>
        </div>
      </div>
      <div className="timer">
        <span id="time">{clock(position)}</span>
        <input
          type="range"
          id="progress"
          min="0"
          step=".1"
          max={track.duration}
          aria-label="Seek demo track"
          value={position}
          onChange={(e) => seek(e.target.valueAsNumber)}
          style={{ "--played": (position / track.duration) * 100 + "%" }}
        />
        <span id="duration">{clock(track.duration)}</span>
      </div>
    </div>
  );
}

export default function Demo({ player }) {
  const { track, toggle, skip, error } = player;
  const [theme, setTheme] = useState("Adaptive");
  const [visible, setVisible] = useState(true);
  const fixed = useRef("Neutral");
  const demo = useRef();
  function changeTheme(name) {
    if (name !== "Adaptive") fixed.current = name;
    setTheme(name);
  }
  const actions = {
    " ": ["Play / pause", toggle],
    p: ["Prev", () => skip(-1)],
    n: ["Next", () => skip(1)],
    t: [
      "Theme",
      () => changeTheme(themes[(themes.indexOf(theme) + 1) % themes.length]),
    ],
    y: ["Lyrics", () => setVisible(!visible)],
  };
  const onKey = useEffectEvent((e) => {
    if (
      e.repeat ||
      e.ctrlKey ||
      e.metaKey ||
      e.altKey ||
      e.target.closest("select,input:not([type=range]),a") ||
      (e.key === " " && e.target.closest("button"))
    )
      return;
    const box = demo.current.getBoundingClientRect();
    if (box.bottom < 0 || box.top > innerHeight) return;
    if (e.key === "T")
      changeTheme(theme === "Adaptive" ? fixed.current : "Adaptive");
    else if (Object.hasOwn(actions, e.key)) {
      e.preventDefault();
      actions[e.key][1]();
    }
  });
  useEffect(() => {
    function handle(e) {
      onKey(e);
    }
    document.addEventListener("keydown", handle);
    return () => document.removeEventListener("keydown", handle);
  }, []);
  const [hot, selection, panel, text, quiet, bright] =
    theme === "Adaptive"
      ? [track.hot, track.selection]
      : (palettes[theme] ?? []);
  return (
    <figure
      id="demo"
      className="demo-zone wrap"
      ref={demo}
      aria-label="Interactive terminal with original instrumental loops"
    >
      <div
        className="player"
        style={{
          "--hot": hot,
          "--selection": selection,
          "--panel": panel,
          "--text": text,
          "--quiet": quiet,
          "--bright": bright,
        }}
      >
        <Titlebar theme={theme} setTheme={changeTheme} />
        <div className="console">
          <Sidebar />
          <Queue player={player} />
          <Visuals player={player} visible={visible} toggle={actions.y[1]} />
        </div>
        <Deck player={player} />
      </div>
      <figcaption className="caption">
        <span id="demo-note">
          {error
            ? "Audio unavailable in this view. Open the page in a browser to play."
            : "Select a track to hear an original demo loop."}
        </span>
        {Object.entries(actions).map(([key, [label, action]]) => (
          <button key={key} onClick={action}>
            <kbd>{key === " " ? "Space" : key}</kbd> {label}
          </button>
        ))}
      </figcaption>
    </figure>
  );
}
