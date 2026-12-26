export const tracks = [
  {
    title: "Afterglow",
    artist: "Rin Yamada",
    album: "Paper Suns",
    duration: 222,
    hot: "#ff7054",
    selection: "#33201c",
    pitch: 0,
    lyrics: [
      "Where the river turns",
      "Stay till the light fades",
      "The sky is burning low",
      "We follow the quiet road",
      "Over the valley tonight",
      "A little closer to home",
    ],
  },
  {
    title: "Low Tide",
    artist: "Salt Archive",
    album: "Still Water",
    duration: 256,
    hot: "#83b9e0",
    selection: "#213647",
    pitch: -5,
    lyrics: [
      "Watch the tide roll in",
      "We slip beneath the blue",
      "Small boats drift away",
      "The shore is out of view",
    ],
  },
  {
    title: "Sunroom",
    artist: "Milo North",
    album: "In Passing",
    duration: 194,
    hot: "#e8b25e",
    selection: "#403324",
    pitch: 3,
    lyrics: [
      "Dust across the light",
      "Windows open wide",
      "All that time we had",
      "Sitting side by side",
    ],
  },
  {
    title: "Half Speed",
    artist: "Aya Lane",
    album: "Slow Motion",
    duration: 238,
    hot: "#f1a394",
    selection: "#422d2b",
    pitch: -2,
    lyrics: [
      "Neon on the glass",
      "Your reflection blurs",
      "Every second lasts",
      "Longer than the first",
    ],
  },
  {
    title: "Night Bus",
    artist: "Lumen Radio",
    album: "After Hours",
    duration: 285,
    hot: "#a3cbd8",
    selection: "#213639",
    pitch: -7,
    lyrics: [
      "One last ride uptown",
      "Sleepy avenue",
      "No one else around",
      "Just the open view",
    ],
  },
  {
    title: "First Light",
    artist: "Elio March",
    album: "Daybreak",
    duration: 211,
    hot: "#ffab68",
    selection: "#462b20",
    pitch: 5,
    lyrics: [
      "Morning on the steps",
      "Coffee on the stove",
      "All the city wakes",
      "In a coat of gold",
    ],
  },
];
export const clock = (seconds) =>
  Math.floor(seconds / 60) +
  ":" +
  String(Math.floor(seconds % 60)).padStart(2, "0");

export const palettes = {
  "Tokyo Night": [
    "#7aa2f7",
    "#2a2f41",
    "#1a1b26",
    "#c0caf5",
    "#97a1cc",
    "#ffffff",
  ],
  Gruvbox: ["#fabd2f", "#3c3836", "#282828", "#ebdbb2", "#bdae93", "#fbf1c7"],
  Nord: ["#88c0d0", "#3b4252", "#2e3440", "#d8dee9", "#adb9cf", "#eceff4"],
  Dracula: ["#cfaefa", "#44475a", "#282a36", "#f8f8f2", "#abb5d9", "#ffffff"],
  Dawn: ["#20607a", "#dfdad9", "#faf4ed", "#575279", "#655f73", "#1f1d2e"],
  Paper: ["#1c6b8c", "#e8e5d8", "#fffef7", "#33322e", "#686557", "#111110"],
};
