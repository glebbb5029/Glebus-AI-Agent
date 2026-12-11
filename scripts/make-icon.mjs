/**
 * Генератор исходной иконки приложения (1024×1024 PNG) без внешних зависимостей.
 * Рисует встроенного маскота Glebus на тёмном скруглённом фоне.
 *
 * Запуск: node scripts/make-icon.mjs
 * Затем: npx tauri icon app-icon.png
 */
import { deflateSync } from "node:zlib";
import { writeFileSync } from "node:fs";

const SIZE = 1024;
const SS = 2; // суперсэмплинг 2×2 для сглаживания
const W = SIZE * SS;

const buf = new Float32Array(W * W * 4);

const clamp01 = (v) => Math.min(1, Math.max(0, v));

function blend(i, r, g, b, a) {
  if (a <= 0) return;
  const da = buf[i + 3];
  const outA = a + da * (1 - a);
  if (outA <= 0) return;
  buf[i] = (r * a + buf[i] * da * (1 - a)) / outA;
  buf[i + 1] = (g * a + buf[i + 1] * da * (1 - a)) / outA;
  buf[i + 2] = (b * a + buf[i + 2] * da * (1 - a)) / outA;
  buf[i + 3] = outA;
}

const circle = (px, py, cx, cy, r) => Math.hypot(px - cx, py - cy) - r;

function roundRect(px, py, cx, cy, hw, hh, r) {
  const qx = Math.abs(px - cx) - hw + r;
  const qy = Math.abs(py - cy) - hh + r;
  return (
    Math.hypot(Math.max(qx, 0), Math.max(qy, 0)) +
    Math.min(Math.max(qx, qy), 0) -
    r
  );
}

function lineSeg(px, py, ax, ay, bx, by, half) {
  const abx = bx - ax;
  const aby = by - ay;
  const apx = px - ax;
  const apy = py - ay;
  const t = Math.min(
    1,
    Math.max(0, (apx * abx + apy * aby) / (abx * abx + aby * aby))
  );
  return Math.hypot(apx - abx * t, apy - aby * t) - half;
}

function gradBody(py) {
  const t = clamp01((py - 260) / 620);
  return [
    (0.27 - 0.19 * t),
    (0.9 - 0.41 * t),
    (0.8 - 0.36 * t),
  ];
}

for (let y = 0; y < W; y += 1) {
  const py = (y + 0.5) / SS;
  for (let x = 0; x < W; x += 1) {
    const px = (x + 0.5) / SS;
    const i = (y * W + x) * 4;

    // Фон: тёмный скруглённый квадрат с бирюзовым свечением
    const bg = roundRect(px, py, 512, 512, 512, 512, 224);
    if (bg < 0.7) {
      const t = clamp01((px + py) / 2048);
      let r = 13 - 7 * t;
      let g = 27 - 13 * t;
      let b = 45 - 22 * t;
      const glow = Math.max(0, 1 - Math.hypot(px - 330, py - 240) / 680);
      r += 10 * glow;
      g += 46 * glow;
      b += 42 * glow;
      blend(i, r / 255, g / 255, b / 255, clamp01(0.5 - bg));
    }

    // Антенна
    const antenna = lineSeg(px, py, 512, 330, 512, 200, 13);
    if (antenna < 0.7) {
      blend(i, 0.06, 0.62, 0.57, clamp01(0.5 - antenna));
    }

    const ballOuter = circle(px, py, 512, 168, 50);
    if (ballOuter < 0.7) {
      blend(i, 0.043, 0.42, 0.38, clamp01(0.5 - ballOuter));
    }
    const ballInner = circle(px, py, 512, 168, 38);
    if (ballInner < 0.7) {
      blend(i, 0.18, 0.83, 0.75, clamp01(0.5 - ballInner));
    }

    // Тело: тёмная окантовка + градиент
    const bodyOuter = circle(px, py, 512, 566, 300);
    if (bodyOuter < 0.7) {
      blend(i, 0.043, 0.42, 0.38, clamp01(0.5 - bodyOuter));
    }
    const bodyInner = circle(px, py, 512, 566, 286);
    if (bodyInner < 0.7) {
      const [r, g, b] = gradBody(py);
      blend(i, r, g, b, clamp01(0.5 - bodyInner));
    }

    // Блик сверху слева
    const shine = circle(px, py, 408, 386, 54);
    if (shine < 0.7) {
      blend(i, 1, 1, 1, 0.12 * clamp01(0.5 - shine));
    }

    // Маска-лицо
    const plate = roundRect(px, py, 512, 566, 120, 102, 48);
    if (plate < 0.7) {
      blend(i, 0.043, 0.071, 0.125, clamp01(0.5 - plate));
    }

    // Глаза
    for (const cx of [464, 560]) {
      const eye = roundRect(px, py, cx, 548, 17, 25, 16);
      if (eye < 0.7) {
        blend(i, 0.9, 0.98, 0.97, clamp01(0.5 - eye));
      }
      const glint = circle(px, py, cx - 5, 538, 5.5);
      if (glint < 0.7) {
        blend(i, 1, 1, 1, 0.95 * clamp01(0.5 - glint));
      }
    }

    // Улыбка
    const mouth = lineSeg(px, py, 486, 628, 538, 628, 8);
    if (mouth < 0.7) {
      blend(i, 0.9, 0.98, 0.97, clamp01(0.5 - mouth));
    }

    // Щёчки
    for (const cx of [402, 622]) {
      const cheek = circle(px, py, cx, 608, 19);
      if (cheek < 0.7) {
        blend(i, 0.96, 0.45, 0.71, 0.45 * clamp01(0.5 - cheek));
      }
    }
  }
}

// Даунсэмплинг SS×SS с корректным усреднением альфы
const out = new Uint8ClampedArray(SIZE * SIZE * 4);
for (let y = 0; y < SIZE; y += 1) {
  for (let x = 0; x < SIZE; x += 1) {
    let r = 0;
    let g = 0;
    let b = 0;
    let a = 0;
    for (let dy = 0; dy < SS; dy += 1) {
      for (let dx = 0; dx < SS; dx += 1) {
        const j = ((y * SS + dy) * W + (x * SS + dx)) * 4;
        const pa = buf[j + 3];
        r += buf[j] * pa;
        g += buf[j + 1] * pa;
        b += buf[j + 2] * pa;
        a += pa;
      }
    }
    const o = (y * SIZE + x) * 4;
    if (a > 0) {
      out[o] = Math.round((r / a) * 255);
      out[o + 1] = Math.round((g / a) * 255);
      out[o + 2] = Math.round((b / a) * 255);
    }
    out[o + 3] = Math.round((a / (SS * SS)) * 255);
  }
}

// --- PNG-энкодер ---
const crcTable = new Uint32Array(256);
for (let n = 0; n < 256; n += 1) {
  let c = n;
  for (let k = 0; k < 8; k += 1) {
    c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  }
  crcTable[n] = c >>> 0;
}

function crc32(bytes) {
  let c = 0xffffffff;
  for (let i = 0; i < bytes.length; i += 1) {
    c = crcTable[(c ^ bytes[i]) & 0xff] ^ (c >>> 8);
  }
  return (c ^ 0xffffffff) >>> 0;
}

function chunk(type, data) {
  const typeBytes = Buffer.from(type, "ascii");
  const body = Buffer.concat([typeBytes, Buffer.from(data)]);
  const header = Buffer.alloc(4);
  header.writeUInt32BE(data.length, 0);
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(body), 0);
  return Buffer.concat([header, body, crc]);
}

const ihdr = Buffer.alloc(13);
ihdr.writeUInt32BE(SIZE, 0);
ihdr.writeUInt32BE(SIZE, 4);
ihdr[8] = 8; // bit depth
ihdr[9] = 6; // RGBA
ihdr[10] = 0;
ihdr[11] = 0;
ihdr[12] = 0;

const stride = SIZE * 4;
const raw = Buffer.alloc((stride + 1) * SIZE);
for (let y = 0; y < SIZE; y += 1) {
  raw[y * (stride + 1)] = 0;
  Buffer.from(out.buffer, y * stride, stride).copy(
    raw,
    y * (stride + 1) + 1
  );
}

const png = Buffer.concat([
  Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
  chunk("IHDR", ihdr),
  chunk("IDAT", deflateSync(raw, { level: 9 })),
  chunk("IEND", Buffer.alloc(0)),
]);

writeFileSync(new URL("../app-icon.png", import.meta.url), png);
console.log(`app-icon.png: ${SIZE}×${SIZE}, ${(png.length / 1024).toFixed(1)} KiB`);
