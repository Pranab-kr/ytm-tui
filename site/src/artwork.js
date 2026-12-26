import { tracks } from "./tracks.js";
// Seeded artwork keeps the thumbnail and the large print identical on every visit.
function artwork(index) {
  const canvas = document.createElement("canvas"),
    n = 480,
    scale = index === 0 ? 2 : 1;
  canvas.width = canvas.height = n * scale;
  const ctx = canvas.getContext("2d", { willReadFrequently: true });
  ctx.scale(scale, scale);
  let seed = 1977 + index * 701;
  const random = () =>
    (seed = (Math.imul(1664525, seed) + 1013904223) >>> 0) / 4294967296;
  function gradient(colors) {
    const fill = ctx.createLinearGradient(0, 0, 0, n);
    colors.forEach((color, i) =>
      fill.addColorStop(i / (colors.length - 1), color),
    );
    ctx.fillStyle = fill;
    ctx.fillRect(0, 0, n, n);
  }
  function circle(x, y, r, color) {
    ctx.fillStyle = color;
    ctx.beginPath();
    ctx.arc(x, y, r, 0, 2 * Math.PI);
    ctx.fill();
  }
  function ridge(points, color, rough, forest) {
    const yAt = [];
    function split(x1, y1, x2, y2, scale) {
      if (x2 - x1 < 2) {
        yAt[x1] = y1;
        return;
      }
      const x = (x1 + x2) >> 1,
        y = (y1 + y2) * 0.5 + (random() - 0.5) * scale;
      split(x1, y1, x, y, scale * 0.61);
      split(x, y, x2, y2, scale * 0.61);
    }
    for (let i = 1; i < points.length; i++)
      split(...points[i - 1], ...points[i], rough);
    ctx.fillStyle = color;
    for (let x = 0; x < n; x++) {
      const y = yAt[x];
      ctx.fillRect(x, y, 1, n - y + 1);
      if (forest && random() > 0.41) {
        const height = forest * (0.04 + random() ** 3);
        for (let d = 0; d < height; d += 1.2) {
          const r = d * (0.02 + 0.12 * random());
          ctx.fillRect(x - r, y - height + d, r * 2 + 1, 2);
        }
      }
    }
  }
  if (index === 0) {
    gradient(["#f0340c", "#ff551b", "#ff7932"]);
    circle(273, 181, 123, "#fff3cf");
    // Broken wisps of cloud across the sun.
    for (let i = 0; i < 100; i++) {
      ctx.fillStyle = "rgba(255,119,53," + random() * 0.18 + ")";
      ctx.fillRect(
        130 + random() * 155,
        177 + random() * 75,
        random() * 200,
        random() * 2,
      );
    }
    ridge(
      [
        [0, 222],
        [66, 179],
        [124, 216],
        [186, 185],
        [252, 226],
        [335, 162],
        [407, 188],
        [480, 176],
      ],
      "#ff6c31",
      26,
      0,
    );
    ridge(
      [
        [0, 155],
        [67, 183],
        [126, 243],
        [214, 224],
        [278, 264],
        [346, 213],
        [480, 254],
      ],
      "#ea4519",
      33,
      1,
    );
    ridge(
      [
        [0, 273],
        [138, 278],
        [240, 286],
        [323, 254],
        [420, 195],
        [480, 179],
      ],
      "#b62f13",
      32,
      4,
    );
    ridge(
      [
        [0, 223],
        [60, 235],
        [161, 277],
        [224, 293],
        [332, 334],
        [480, 246],
      ],
      "#8f2615",
      26,
      6,
    );
    ridge(
      [
        [0, 312],
        [103, 296],
        [212, 326],
        [313, 281],
        [400, 264],
        [480, 215],
      ],
      "#551e15",
      17,
      9,
    );
    ridge(
      [
        [0, 232],
        [76, 266],
        [147, 298],
        [261, 351],
        [360, 362],
        [480, 314],
      ],
      "#331d19",
      19,
      12,
    );
    ridge(
      [
        [0, 335],
        [114, 372],
        [243, 366],
        [345, 328],
        [417, 308],
        [480, 285],
      ],
      "#201b19",
      16,
      19,
    );
    ridge(
      [
        [0, 272],
        [70, 326],
        [235, 383],
        [321, 361],
        [480, 323],
      ],
      "#121416",
      11,
      38,
    );
    ctx.strokeStyle = "#201a17";
    ctx.lineWidth = 2.2;
    for (const [x, y, r] of [
      [69, 121, 9],
      [95, 97, 6],
      [120, 112, 10],
      [147, 80, 5],
      [166, 104, 6],
      [195, 91, 4],
    ]) {
      ctx.beginPath();
      ctx.moveTo(x - r, y - 3);
      ctx.quadraticCurveTo(x - 3, y - 3, x, y + 3);
      ctx.quadraticCurveTo(x + 3, y - 2, x + r, y - 5);
      ctx.stroke();
    }
  } else if (index === 5) {
    gradient(["#ec8653", "#ffceb2", "#fff1d8"]);
    circle(168, 167, 97, "#ffe5ae");
    for (let i = 0; i < 150; i++) {
      ctx.fillStyle = "rgba(255,211,163," + random() * 0.16 + ")";
      ctx.fillRect(
        random() * 540 - 80,
        110 + random() * 139,
        random() * 164,
        random() * 2 + 0.4,
      );
    }
    ridge(
      [
        [0, 178],
        [92, 249],
        [158, 214],
        [242, 261],
        [324, 223],
        [405, 248],
        [480, 217],
      ],
      "#dd5e32",
      32,
      0,
    );
    ridge(
      [
        [0, 254],
        [67, 237],
        [167, 300],
        [255, 265],
        [308, 273],
        [419, 202],
        [480, 157],
      ],
      "#ad3b21",
      43,
      4,
    );
    ridge(
      [
        [0, 212],
        [80, 265],
        [198, 329],
        [239, 327],
        [343, 295],
        [480, 244],
      ],
      "#75261c",
      37,
      7,
    );
    ridge(
      [
        [0, 257],
        [90, 301],
        [243, 377],
        [376, 341],
        [480, 328],
      ],
      "#411d19",
      31,
      14,
    );
    ridge(
      [
        [0, 390],
        [88, 403],
        [240, 416],
        [340, 370],
        [480, 279],
      ],
      "#201a17",
      26,
      26,
    );
    ridge(
      [
        [0, 350],
        [60, 371],
        [194, 432],
        [370, 456],
        [480, 418],
      ],
      "#121518",
      22,
      43,
    );
    ctx.strokeStyle = "#271d18";
    ctx.lineWidth = 2;
    for (const [x, y, r] of [
      [94, 130, 9],
      [116, 107, 6],
      [138, 125, 5],
      [187, 145, 8],
      [205, 127, 4],
    ]) {
      ctx.beginPath();
      ctx.moveTo(x - r, y - 3);
      ctx.quadraticCurveTo(x - 3, y - 3, x, y + 3);
      ctx.quadraticCurveTo(x + 3, y - 2, x + r, y - 5);
      ctx.stroke();
    }
  } else if (index === 1) {
    gradient(["#142f45", "#5489a7", "#fff1da", "#8ab6d1", "#1b4363"]);
    circle(296, 203, 62, "#f6ebce");
    for (let i = 0; i < 2300; i++) {
      const y = 257 + random() * 230;
      ctx.fillStyle = random() > 0.5 ? "#32699185" : "#f7e6be83";
      ctx.fillRect(random() * 530 - 50, y, random() * 51, random() * 3);
    }
    ridge(
      [
        [0, 143],
        [61, 168],
        [190, 290],
        [300, 321],
        [480, 371],
      ],
      "#152b39",
      21,
      12,
    );
  } else if (index === 2 || index === 3) {
    gradient(index === 2 ? ["#eab84e", "#f8ded2"] : ["#ffad98", "#b14b41"]);
    ctx.save();
    ctx.translate(240, 215);
    ctx.rotate(index === 2 ? -0.5 : 0.36);
    for (let i = 0; i < 14; i++)
      circle(
        0,
        (i - 7) * 5,
        168 - i * 11,
        i % 2 ? "#f6e4ce" : index === 2 ? "#392d20" : "#79251e",
      );
    circle(0, 25, 34, index === 2 ? "#e44215" : "#f29876");
    ctx.restore();
  } else {
    gradient(["#101727", "#314f68", "#f3a069"]);
    circle(113, 141, 52, "#e6daca");
    for (let x = 0; x < n; x += 27) {
      const y = 140 + random() * 220;
      ctx.fillStyle = "#171b23";
      ctx.fillRect(x, y, 32, n);
      for (let j = y + 8; j < 480; j += 11)
        if (random() > 0.7) {
          ctx.fillStyle = "#edb369";
          ctx.fillRect(x + 6, j, 8, 5);
        }
    }
  }
  // Use the same catalog design on the jacket, player cover and queue thumbnail.
  const { title, artist } = tracks[index];
  ctx.fillStyle = [2, 3, 5].includes(index) ? "#271c19" : "#fff8e2";
  ctx.font = "bold 14px monospace";
  ctx.fillText("YTM—00" + (index + 1), 26, 36);
  ctx.fillText("STEREO", 398, 36);
  if (index !== 2) ctx.fillStyle = "#fff8e2";
  ctx.font = "bold 46px Arial";
  ctx.letterSpacing = "-2.4px";
  ctx.fillText(title, 23, 422);
  ctx.letterSpacing = "2.4px";
  ctx.font = "bold 15px monospace";
  ctx.fillText(artist.toUpperCase(), 26, 450);
  for (let x = 380; x < 453; x += 2 + Math.floor(random() * 4)) {
    ctx.fillRect(x, 414, 1 + random() * 2, 36);
  }
  const frame = ctx.getImageData(0, 0, canvas.width, canvas.height);
  for (let k = 0; k < frame.data.length; k += 4) {
    const noise = (random() + random() - 1) * (index === 0 ? 60 : 40);
    for (let channel = k; channel < k + 3; channel++)
      frame.data[channel] += noise;
  }
  ctx.putImageData(frame, 0, 0);
  return canvas;
}
const covers = new Map();
export function coverFor(index) {
  if (!covers.has(index)) covers.set(index, artwork(index));
  return covers.get(index);
}
export function makeThumbnail(index) {
  const thumb = document.createElement("canvas");
  thumb.width = thumb.height = 80;
  thumb.getContext("2d").drawImage(coverFor(index), 0, 0, 80, 80);
  return thumb.toDataURL();
}
