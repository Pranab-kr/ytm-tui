export function Logo() {
  return (
    <svg className="mark" aria-hidden="true" viewBox="0 0 40 40">
      <use href="./icon.svg#prompt" />
    </svg>
  );
}
export function Icon({ name }) {
  return (
    <svg className="icon" aria-hidden="true">
      <use href={"#" + name} />
    </svg>
  );
}
export function Symbols() {
  return (
    <svg
      className="sprite"
      aria-hidden="true"
      xmlns="http://www.w3.org/2000/svg"
    >
      <symbol id="logo" viewBox="0 0 36 30">
        <path fill="currentColor" d="M0 21h6V11h6V2h6v16h6V8h6v13h6v7H0z" />
      </symbol>
      <symbol id="chevron" viewBox="0 0 24 24">
        <path d="m6 9 6 6 6-6" />
      </symbol>
      <symbol id="contrast" viewBox="0 0 24 24">
        <circle cx="12" cy="12" r="9" />
        <path fill="currentColor" d="M12 3a9 9 0 0 0 0 18Z" />
      </symbol>
      <symbol id="os-windows" viewBox="0 0 24 24">
        <path
          fill="currentColor"
          stroke="none"
          d="M2 2h9v9H2zm11 0h9v9h-9zM2 13h9v9H2zm11 0h9v9h-9z"
        />
      </symbol>
      <symbol id="os-arch" viewBox="0 0 24 24">
        <path
          fill="currentColor"
          stroke="none"
          d="M12 1C11 3.9 10.3 5.5 9.3 7.5L12 10 8.8 8.6 1.5 22l7.3-3.9c-.1-6.6 6.5-6.6 6.4 0l7.3 3.9-3.6-6.5-3.1-2.3 2.4.9C15.8 9.7 13.5 5.6 12 1Z"
        />
      </symbol>
      <symbol id="os-source" viewBox="0 0 24 24">
        <path d="m7 7-5 5 5 5m10-10 5 5-5 5M14 4l-4 16" />
      </symbol>
      <symbol id="github" viewBox="0 0 24 24">
        <path
          fill="currentColor"
          stroke="none"
          d="M12 .7a11.6 11.6 0 0 0-3.67 22.6c.58.1.79-.25.79-.56V20.6c-3.24.7-3.92-1.37-3.92-1.37-.53-1.35-1.3-1.7-1.3-1.7-1.06-.72.08-.71.08-.71 1.17.08 1.78 1.2 1.78 1.2 1.05 1.79 2.74 1.27 3.41.97.1-.76.41-1.27.75-1.56-2.58-.3-5.3-1.3-5.3-5.76 0-1.27.46-2.31 1.2-3.12-.12-.29-.51-1.48.12-3.08 0 0 .98-.31 3.2 1.19a11.2 11.2 0 0 1 5.8 0c2.23-1.5 3.2-1.19 3.2-1.19.64 1.6.24 2.79.12 3.08.75.81 1.2 1.85 1.2 3.12 0 4.48-2.72 5.46-5.31 5.75.42.36.79 1.07.79 2.15v3.17c0 .31.21.67.8.56A11.6 11.6 0 0 0 12 .7Z"
        />
      </symbol>
      <symbol id="out" viewBox="0 0 24 24">
        <path d="M5 19 19 5M6 5h13v13" />
      </symbol>
      <symbol id="arrow" viewBox="0 0 24 24">
        <path d="M4 12h16m-7-7 7 7-7 7" />
      </symbol>
      <symbol id="download" viewBox="0 0 24 24">
        <path d="M12 3v12m-5-5 5 5 5-5M4 16v4h16v-4" />
      </symbol>
      <symbol id="start" viewBox="0 0 24 24">
        <path fill="currentColor" d="m6 4 13 8-13 8Z" />
      </symbol>
      <symbol id="pause" viewBox="0 0 24 24">
        <path strokeWidth="4" d="M8 5v14M16 5v14" />
      </symbol>
      <symbol id="next" viewBox="0 0 24 24">
        <path fill="currentColor" d="m5 5 11 7L5 19Z" />
        <path d="M19 5v14" />
      </symbol>
      <symbol id="home" viewBox="0 0 24 24">
        <path d="m3 10 9-8 9 8v11h-7v-7h-4v7H3Z" />
      </symbol>
      <symbol id="list" viewBox="0 0 24 24">
        <path d="M3 5h18M3 12h18M3 19h11" />
      </symbol>
      <symbol id="heart" viewBox="0 0 24 24">
        <path d="M12 21 4 13C-3 6 7-1 12 6c5-7 15 0 8 7Z" />
      </symbol>
      <symbol id="disc" viewBox="0 0 24 24">
        <circle cx="12" cy="12" r="9.8" />
        <circle cx="12" cy="12" r="3" />
      </symbol>
      <symbol id="person" viewBox="0 0 24 24">
        <circle cx="12" cy="7" r="4.3" />
        <path d="M4 21a8 7 0 0 1 16 0" />
      </symbol>
      <symbol id="queue" viewBox="0 0 24 24">
        <path d="M2 5h14M2 12h10M2 19h10m4-7 6 4-6 4Z" />
      </symbol>
      <symbol id="search" viewBox="0 0 24 24">
        <circle cx="10.5" cy="10.5" r="7.5" />
        <path d="m16 16 5 5" />
      </symbol>
      <symbol id="copy" viewBox="0 0 24 24">
        <rect x="8" y="8" width="13" height="13" rx="2" />
        <path d="M5 16H3V3h13v2" />
      </symbol>
      <symbol id="tick" viewBox="0 0 24 24">
        <path d="m4 12 5 5L20 6" />
      </symbol>
      <symbol id="terminal" viewBox="0 0 24 24">
        <path d="m4 6 6 6-6 6m9 0h7" />
      </symbol>
    </svg>
  );
}
