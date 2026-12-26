import { useEffect, useEffectEvent, useRef, useState } from "react";
import {
  Terminal,
  Palette,
  ChevronDown,
  Play,
  Pause,
  SkipForward,
  SkipBack,
  ListMusic,
  Volume2,
  VolumeX,
  Mic2,
  Disc3,
  AudioLines,
} from "lucide-react";
import { tracks, palettes, clock } from "./tracks";
import "./demo.css";

const themes = ["Adaptive", "Neutral", ...Object.keys(palettes)];
const cover = (index) => "./covers/" + index + ".webp";

function Queue({ player }) {
  return (
    <div className="queue">
      <h2>
        <ListMusic />
        Queue <Spectrum analyser={player.analyser} />{" "}
        <small>{tracks.length} tracks</small>
      </h2>
      {tracks.map((item, i) => (
        <button
          key={item.title}
          aria-pressed={i === player.index}
          onClick={() =>
            i === player.index ? player.toggle() : player.play(i, 0)
          }
        >
          <span className="number">
            {i === player.index ? (
              <AudioLines />
            ) : (
              String(i + 1).padStart(2, "0")
            )}
          </span>
          <span>{item.title}</span>
          <span className="artist">{item.artist}</span>
          <span>{clock(item.duration)}</span>
        </button>
      ))}
    </div>
  );
}

function Lyrics({ player, visible, toggle }) {
  const { track, position, seek } = player;
  const line = Math.floor(position / 4);
  return (
    <div className="lyrics">
      <h2>
        <button onClick={toggle} aria-expanded={visible} aria-controls="verse">
          <Mic2 />
          Lyrics <kbd>y</kbd>
        </button>
      </h2>
      <div id="verse" hidden={!visible}>
        {[-2, -1, 0, 1, 2].map((delta) => {
          const index = line + delta;
          const text = track.lyrics[index % track.lyrics.length];
          return index < 0 || index * 4 >= track.duration ? (
            <div key={delta} />
          ) : (
            <button
              key={delta}
              aria-current={delta === 0}
              onClick={() => seek(index * 4)}
              title={"Seek to " + clock(index * 4)}
            >
              {text}
            </button>
          );
        })}
      </div>
      {!visible && (
        <button className="show" onClick={toggle}>
          Show lyrics
        </button>
      )}
    </div>
  );
}

function Transport({ player }) {
  const { playing, toggle, skip, position, track, seek, volume, setVolume } =
    player;
  const previous = useRef(0.8);
  function mute() {
    if (volume) previous.current = volume;
    setVolume(volume ? 0 : previous.current);
  }
  return (
    <div className="transport">
      <div className="controls">
        <button aria-label="Previous track" onClick={() => skip(-1)}>
          <SkipBack />
        </button>
        <button
          className="play"
          aria-label={playing ? "Pause demo" : "Play demo"}
          onClick={toggle}
        >
          {playing ? <Pause /> : <Play />}
        </button>
        <button aria-label="Next track" onClick={() => skip(1)}>
          <SkipForward />
        </button>
      </div>
      <label className="progress">
        {clock(position)}
        <input
          type="range"
          min="0"
          max={track.duration}
          step=".1"
          aria-label="Seek demo track"
          aria-valuetext={clock(position)}
          value={position}
          onChange={(e) => seek(e.target.valueAsNumber)}
          style={{ "--fill": (position / track.duration) * 100 + "%" }}
        />
        {clock(track.duration)}
      </label>
      <div className="volume">
        <button aria-label={volume ? "Mute" : "Unmute"} onClick={mute}>
          {volume ? <Volume2 /> : <VolumeX />}
        </button>
        <input
          type="range"
          aria-label="Volume"
          min="0"
          max="1"
          step=".01"
          value={volume}
          onChange={(e) => setVolume(e.target.valueAsNumber)}
          style={{ "--fill": volume * 100 + "%" }}
        />
      </div>
    </div>
  );
}

export default function Demo({ player }) {
  const { track, index, toggle, skip, error } = player;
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
      e.target.closest("input,select,a") ||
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
      className="wrap"
      ref={demo}
      aria-label="Interactive player demo"
    >
      <div
        className="terminal"
        style={{
          "--hot": hot,
          "--selection": selection,
          "--panel": panel,
          "--text": text,
          "--quiet": quiet,
          "--bright": bright,
        }}
      >
        <div className="titlebar">
          <div aria-hidden="true" className="dots">
            <i />
            <i />
            <i />
          </div>
          <span>
            <Terminal /> ytm-tui <b>—</b> live demo
          </span>
          <label>
            <Palette />
            <select
              value={theme}
              onChange={(e) => changeTheme(e.target.value)}
              aria-label="Demo theme"
            >
              {themes.map((name) => (
                <option key={name}>{name}</option>
              ))}
            </select>
            <ChevronDown />
          </label>
        </div>
        <div className="panels">
          <div className="current">
            <h2>
              <Disc3 />
              Now playing
            </h2>
            <button
              onClick={toggle}
              aria-label={(player.playing ? "Pause " : "Play ") + track.title}
            >
              <img src={cover(index)} alt="" width="168" height="168" />
            </button>
            <div aria-live="polite">
              <strong>{track.title}</strong>
              <span>
                {track.artist} · {track.album}
              </span>
            </div>
          </div>
          <Queue player={player} />
          <Lyrics player={player} visible={visible} toggle={actions.y[1]} />
        </div>
        <Transport player={player} />
      </div>
      <figcaption>
        <span role="status">
          {error
            ? "Audio unavailable. Try another browser."
            : "Original demo loops · Click a lyric to seek"}
        </span>
        <div>
          {Object.entries(actions).map(([key, [label, action]]) => (
            <button key={key} onClick={action}>
              <kbd>{key === " " ? "Space" : key}</kbd>
              {label}
            </button>
          ))}
        </div>
      </figcaption>
    </figure>
  );
}

// The first 24 bins cover the fundamental notes of the demo instruments.
function Spectrum({ analyser }) {
  const canvas = useRef();
  useEffect(() => {
    if (!analyser || matchMedia("(prefers-reduced-motion: reduce)").matches)
      return;
    const el = canvas.current;
    const ctx = el.getContext("2d");
    const bins = new Uint8Array(24);
    const id = setInterval(() => {
      analyser.getByteFrequencyData(bins);
      ctx.clearRect(0, 0, el.width, el.height);
      ctx.fillStyle = getComputedStyle(el).color;
      bins.forEach((value, i) => {
        const h = 3 + Math.round((value / 255) * 34);
        ctx.fillRect(i * 6, 20 - h / 2, 4, h);
      });
    }, 85);
    return () => clearInterval(id);
  }, [analyser]);
  return analyser ? (
    <canvas ref={canvas} width="144" height="40" aria-hidden="true" />
  ) : null;
}
