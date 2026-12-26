import { useEffect, useLayoutEffect } from "react";
import { createRoot } from "react-dom/client";
import Page from "./Page.jsx";
import { Record } from "./Record.jsx";
import Demo from "./Demo.jsx";
import { usePlayer } from "./usePlayer.js";
import "./style.css";

function App() {
  const player = usePlayer();
  const { hot, vivid, deep } = player.track;
  useLayoutEffect(() => {
    const root = document.documentElement;
    root.style.setProperty("--cover", hot);
    root.style.setProperty("--vivid", vivid);
    root.style.setProperty("--deep", deep);
    // A favicon has its own document, so it cannot inherit the page's CSS variables.
    const icon = __ICON_SVG__.replace("currentColor", vivid);
    document.querySelector('link[rel="icon"]').href =
      "data:image/svg+xml," + encodeURIComponent(icon);
  }, [hot, vivid, deep]);
  useEffect(() => {
    document.body.classList.toggle("running", player.playing);
  }, [player.playing]);
  useEffect(() => {
    const reduced = matchMedia("(prefers-reduced-motion: reduce)");
    if (reduced.matches || !window.IntersectionObserver) return;
    const reveal = new IntersectionObserver((entries) => {
      for (const { target, isIntersecting } of entries) {
        if (!isIntersecting) continue;
        reveal.unobserve(target);
        if (!reduced.matches)
          target.animate(
            [
              { opacity: 0.3, translate: "0 20px" },
              { opacity: 1, translate: "0 0" },
            ],
            { duration: 450, easing: "ease-out" },
          );
      }
    });
    document
      .querySelectorAll("#demo, .details section")
      .forEach((el) => reveal.observe(el));
    return () => reveal.disconnect();
  }, []);
  return (
    <Page player={player} record={<Record player={player} />}>
      <Demo player={player} />
    </Page>
  );
}

createRoot(document.getElementById("root")).render(<App />);
