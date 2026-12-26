import { readFileSync } from "node:fs";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import Page from "./src/Page.jsx";

export default defineConfig({
  plugins: [
    react(),
    {
      // Keep all download links and instructions available without JavaScript.
      name: "installation-fallback",
      transformIndexHtml(html) {
        return html.replace("<!--fallback-->", () =>
          renderToStaticMarkup(createElement(Page)),
        );
      },
    },
  ],
  define: {
    __ICON_SVG__: JSON.stringify(
      readFileSync(new URL("./public/icon.svg", import.meta.url), "utf8"),
    ),
  },
  base: "./",
  build: {
    outDir: "../docs",
    emptyOutDir: true,
    license: { fileName: "licenses.md" },
  },
});
