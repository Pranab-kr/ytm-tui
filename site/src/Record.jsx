import { memo, useRef, useLayoutEffect } from "react";
import { Icon } from "./Icons.jsx";
import { coverFor } from "./artwork.js";
import { tracks } from "./tracks.js";

export function Cover({ index, jacket = false }) {
  const canvas = useRef(null);
  const previous = useRef(index);
  const size = jacket ? 800 : 480;
  useLayoutEffect(() => {
    const el = canvas.current;
    el.getContext("2d").drawImage(coverFor(index), 0, 0, size, size);
    if (
      index !== previous.current &&
      !matchMedia("(prefers-reduced-motion: reduce)").matches
    ) {
      el.animate(
        [
          {
            opacity: jacket ? 0.55 : 0.4,
            transform: jacket ? "scale(1.06)" : "scale(.96)",
          },
          { opacity: 1, transform: "scale(1)" },
        ],
        { duration: jacket ? 420 : 320, easing: "ease-out" },
      );
    }
    previous.current = index;
  }, [index, size, jacket]);
  return (
    <canvas
      ref={canvas}
      width={size}
      height={size}
      id={jacket ? "jacket" : "cover"}
      aria-hidden={jacket || undefined}
      aria-label={jacket ? undefined : "Illustrated cover art"}
    />
  );
}

const Waves = memo(function Waves() {
  return (
    <svg
      className="waves"
      viewBox="0 0 900 350"
      preserveAspectRatio="none"
      aria-hidden="true"
    >
      <defs>
        <linearGradient id="fade">
          <stop stopOpacity="0" />
          <stop offset=".2" stopOpacity=".5" />
          <stop offset=".77" stopOpacity=".55" />
          <stop offset="1" stopOpacity="0" />
        </linearGradient>
      </defs>
      <g id="lines" stroke="url(#fade)" fill="none" strokeWidth="1">
        {Array.from({ length: 32 }, (_, i) => {
          const t = i / 31;
          return (
            <path
              key={i}
              style={{ "--delay": -t * 1.6 + "s" }}
              d={`M0 177 C63 ${190 - 130 * t} 86 ${38 + 234 * t} 204 ${187 - 36 * t}
    S425 260 502 174 C594 ${23 + 182 * t} 605 ${298 - 226 * t} 720 ${172 + 39 * t}
    S815 ${-57 + 411 * t} 900 177`}
            />
          );
        })}
      </g>
    </svg>
  );
});

export function Record({ player }) {
  const { playing, track, index, select, toggle, skip } = player;
  function tilt(event) {
    if (
      event.pointerType !== "mouse" ||
      matchMedia("(prefers-reduced-motion: reduce)").matches
    )
      return;
    const stage = event.currentTarget;
    const box = stage.getBoundingClientRect();
    stage.style.setProperty(
      "--pitch",
      (0.5 - (event.clientY - box.top) / box.height) * 10 + "deg",
    );
    stage.style.setProperty(
      "--yaw",
      ((event.clientX - box.left) / box.width - 0.5) * 14 + "deg",
    );
  }
  function reset(event) {
    event.currentTarget.style.removeProperty("--pitch");
    event.currentTarget.style.removeProperty("--yaw");
  }
  return (
    <div className="artwork" onPointerMove={tilt} onPointerLeave={reset}>
      <Waves />
      <button
        className="record"
        onClick={toggle}
        aria-label={`${playing ? "Pause" : "Play"} ${track.title} by ${track.artist} in the ytm-tui demo`}
      >
        <span className="vinyl" aria-hidden="true">
          <svg className="label" viewBox="0 0 100 100">
            <circle cx="50" cy="50" r="50" fill="currentColor" />
            <g fill="none" stroke="#201c1b" strokeWidth=".7">
              <circle cx="50" cy="50" r="46" />
              <circle cx="50" cy="50" r="44" />
              <circle cx="50" cy="50" r="14" />
              <path d="M14 46h18m-18 8h18m36-8h18m-18 8h18" />
            </g>
            <circle cx="50" cy="50" r="4" fill="#f8f7f2" stroke="#201c1b" />
            <use
              href="#logo"
              x="39"
              y="14"
              width="22"
              height="18"
              color="#191918"
            />
            <text
              x="50"
              y="79"
              fontFamily="monospace"
              textAnchor="middle"
              fontWeight="bold"
              fontSize="9"
            >
              ytm-tui
            </text>
          </svg>
        </span>
        <span className="sleeve">
          <Cover index={index} jacket />
        </span>
      </button>
      <div className="record-nav" role="group" aria-label="Browse demo records">
        <button onClick={() => skip(-1)} aria-label="Previous record">
          <Icon name="chevron" />
        </button>
        <div className="indicators">
          {tracks.map(({ title, artist }, i) => {
            const label = title + " by " + artist;
            return (
              <button
                key={title}
                aria-pressed={index === i}
                title={label}
                aria-label={label}
                onClick={() => select(i)}
              />
            );
          })}
        </div>
        <button onClick={() => skip(1)} aria-label="Next record">
          <Icon name="chevron" />
        </button>
      </div>
    </div>
  );
}
