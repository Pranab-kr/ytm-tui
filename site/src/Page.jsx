import { memo, useEffect, useRef, useState } from "react";
import { Icon, Logo, Symbols } from "./Icons.jsx";
import { Guide } from "./Guide.jsx";
import { repo, release, version } from "./release.js";

const themeKey = "ytm-tui-site-theme";
const Header = memo(function Header() {
  const [open, setOpen] = useState(false);
  const menu = useRef(null);
  const [dark, setDark] = useState(
    () =>
      typeof document !== "undefined" &&
      document.documentElement.dataset.siteTheme === "dark",
  );
  useEffect(() => {
    const media = matchMedia("(prefers-color-scheme: dark)");
    function followSystem(e) {
      try {
        if (localStorage.getItem(themeKey)) return;
      } catch {}
      setDark(e.matches);
    }
    media.addEventListener("change", followSystem);
    return () => media.removeEventListener("change", followSystem);
  }, []);
  useEffect(() => {
    document.documentElement.dataset.siteTheme = dark ? "dark" : "light";
    document.querySelector('meta[name="theme-color"]').content = dark
      ? "#09090b"
      : "#fafafa";
  }, [dark]);
  function toggleTheme() {
    setDark(!dark);
    try {
      localStorage.setItem(themeKey, dark ? "light" : "dark");
    } catch {
      /* Use the current tab only. */
    }
  }
  useEffect(() => {
    if (!open) return;
    function dismiss(e) {
      if (!menu.current.contains(e.target)) setOpen(false);
    }
    function escape(e) {
      if (e.key === "Escape") {
        setOpen(false);
        menu.current.focus();
      }
    }
    document.addEventListener("click", dismiss);
    document.addEventListener("keydown", escape);
    return () => {
      document.removeEventListener("click", dismiss);
      document.removeEventListener("keydown", escape);
    };
  }, [open]);
  return (
    <header>
      <div className="navbar wrap">
        <a className="brand" href="#top">
          <Logo />
          ytm-tui
        </a>
        <button
          className="menu-toggle"
          ref={menu}
          onClick={() => setOpen(!open)}
          aria-label="Menu"
          aria-expanded={open}
          aria-controls="navigation"
        >
          <svg className="icon" viewBox="0 0 24 24" aria-hidden="true">
            <path d="M3 7h18M3 17h18" />
          </svg>
        </button>
        <nav
          className={open ? "links open" : "links"}
          onBlur={(event) => {
            if (
              !event.currentTarget.contains(event.relatedTarget) &&
              event.relatedTarget !== menu.current
            )
              setOpen(false);
          }}
          id="navigation"
          aria-label="Main"
        >
          <a href="#demo">Live demo</a>
          <a href="#install">Install</a>
          <a href="#shortcuts">Shortcuts</a>
        </nav>
        <div className="nav-actions">
          <button
            id="site-theme"
            aria-label="Dark mode"
            aria-pressed={dark}
            title={dark ? "Switch to light mode" : "Switch to dark mode"}
            onClick={toggleTheme}
          >
            <svg className="icon moon" viewBox="0 0 24 24" aria-hidden="true">
              <path d="M20.8 13.5A9 9 0 0 1 10.5 3.2 9 9 0 1 0 20.8 13.5Z" />
            </svg>
            <svg className="icon sun" viewBox="0 0 24 24" aria-hidden="true">
              <circle cx="12" cy="12" r="4" />
              <path d="M12 2v2m0 16v2M2 12h2m16 0h2M5 5l1.5 1.5m11 11L19 19M5 19l1.5-1.5m11-11L19 5" />
            </svg>
          </button>
          <a className="btn github" href={repo}>
            <Icon name="github" />
            GitHub
            <Icon name="out" />
          </a>
        </div>
      </div>
    </header>
  );
});

// Without a player the same components render the no-script installation page.
export default function Page({ player, record, children }) {
  return (
    <>
      <Symbols />
      <Header />
      <main>
        <section className="hero" aria-labelledby="headline">
          <div className="wrap hero-inner">
            <div className="intro">
              <a className="release" href={release}>
                <span>v{version}</span>Click lyrics to seek
                <Icon name="arrow" />
              </a>
              <h1 id="headline">
                YouTube Music
                <br />
                in your <span>terminal</span>
              </h1>
              <p>
                Queue songs, follow synced lyrics, and listen offline. All from
                your keyboard on Windows and Linux.
              </p>
              <div className="actions">
                <a className="btn primary" href="#install">
                  <Icon name="download" />
                  Install ytm-tui
                </a>
                {player && (
                  <button className="btn" id="listen" onClick={player.toggle}>
                    <Icon name={player.playing ? "pause" : "start"} />
                    <span>{player.playing ? "Pause" : "Play"} demo</span>
                  </button>
                )}
              </div>
            </div>
            {record}
          </div>
        </section>
        {children}
        <Guide />
      </main>
      <footer className="wrap">
        <a className="brand" href="#top">
          <Logo />
          ytm-tui
        </a>
        <p>Independent open-source project. Unaffiliated with YouTube.</p>
        <div>
          <a href="https://github.com/Pranab-kr/ytm-tui/blob/main/LICENSE">
            MIT License
          </a>
          <a href="https://github.com/Pranab-kr/ytm-tui/issues">Issues ↗</a>
        </div>
      </footer>
    </>
  );
}
