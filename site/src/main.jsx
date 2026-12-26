import { createRoot } from "react-dom/client";
import { useState, useEffect } from "react";
import {
  Sun,
  Moon,
  Menu,
  X,
  ArrowUpRight,
  ChevronRight,
  Download,
  Play,
  Pause,
} from "lucide-react";
import { GitHub } from "./Icons";
import { repo, version, release } from "./release";
import { usePlayer } from "./usePlayer";
import Demo from "./Demo";
import { Install, Shortcuts } from "./Guide";
import "./style.css";

function Brand() {
  return (
    <a href="#top" className="brand">
      <img src="./icon.svg" alt="" />
      ytm-tui
    </a>
  );
}

function Header({ light, setLight }) {
  const [open, setOpen] = useState(false);

  useEffect(() => {
    document.documentElement.dataset.theme = light ? "light" : "dark";
    document.querySelector("meta[name=theme-color]").content = light
      ? "#faf7f3"
      : "#090a0f";
    try {
      localStorage.setItem("ytm-tui-site-theme", light ? "light" : "dark");
    } catch {
      /* Storage is optional. */
    }
  }, [light]);
  return (
    <header
      className="wrap"
      onKeyDown={(e) => {
        if (e.key === "Escape") setOpen(false);
      }}
      onBlur={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget)) setOpen(false);
      }}
    >
      <Brand />
      <nav
        id="navigation"
        aria-label="Main"
        className={open ? "open" : ""}
        onClick={() => setOpen(false)}
      >
        <a href="#demo">Live demo</a>
        <a href="#install">Install</a>
        <a href="#shortcuts">Shortcuts</a>
        <a href={repo + "#getting-started"}>
          Docs <ArrowUpRight />
        </a>
      </nav>
      <div className="nav-actions">
        <button
          aria-label={light ? "Switch to dark mode" : "Switch to light mode"}
          onClick={() => setLight(!light)}
        >
          {light ? <Moon /> : <Sun />}
        </button>
        <a className="button github" href={repo}>
          <GitHub /> GitHub <ArrowUpRight />
        </a>
        <button
          className="menu"
          aria-controls="navigation"
          aria-label="Menu"
          aria-expanded={open}
          onClick={() => setOpen(!open)}
        >
          {open ? <X /> : <Menu />}
        </button>
      </div>
    </header>
  );
}

function Hero({ player, light }) {
  return (
    <section className="hero" aria-label="Introduction">
      <div className="landscape" aria-hidden="true">
        <img
          src={light ? "./dawn.png" : "./afterglow.png"}
          alt=""
          fetchPriority="high"
          style={{
            filter:
              "hue-rotate(" + [0, 192, 26, -29, 160, 12][player.index] + "deg)",
          }}
        />
      </div>
      <div className="wrap">
        <a className="release" href={release}>
          <span>v{version}</span>What’s new <ChevronRight />
        </a>
        <h1>
          YouTube Music
          <br />
          in your <em>terminal</em>
        </h1>
        <p>
          A keyboard-first music player for Windows and Linux. Queue tracks,
          follow synced lyrics, and listen offline.
        </p>
        <div className="actions">
          <a className="button primary" href="#install">
            <Download /> Install ytm-tui
          </a>
          <button className="button" onClick={player.toggle}>
            {player.playing ? <Pause /> : <Play />}
            {player.playing ? "Pause" : "Play"} demo
          </button>
        </div>
      </div>
    </section>
  );
}

function App() {
  const player = usePlayer();
  const [light, setLight] = useState(
    document.documentElement.dataset.theme === "light",
  );
  return (
    <>
      <Header light={light} setLight={setLight} />
      <main>
        <Hero player={player} light={light} />
        <Demo player={player} />
        <Install />
        <Shortcuts />
      </main>
      <footer className="wrap">
        <Brand />
        <p>Independent open-source project. Unaffiliated with YouTube.</p>
        <div>
          <a href={repo + "/blob/main/LICENSE"}>MIT License</a>
          <a href={repo + "/issues"}>
            Issues <ArrowUpRight />
          </a>
        </div>
      </footer>
    </>
  );
}

createRoot(document.getElementById("root")).render(<App />);
