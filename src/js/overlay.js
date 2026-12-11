import { invoke } from "@tauri-apps/api/core";
import { emitTo, listen } from "@tauri-apps/api/event";
import { PhysicalPosition } from "@tauri-apps/api/dpi";
import { getCurrentWindow } from "@tauri-apps/api/window";

import { clamp, loadImage, mascotSVG, normalizeEmotions } from "./shared.js";

const win = getCurrentWindow();
const stage = document.getElementById("stage");
const host = document.getElementById("spriteHost");
const rotator = document.getElementById("spriteRotate");
const bulb = document.getElementById("bulb");

const THROW_SPEED_THRESHOLD = 1100;
const GRAB_PIVOT_Y_RATIO = 0.15;

let config = null;
let emotions = normalizeEmotions(null);
let metrics = { size: 160, side: 48, top: 58, bottom: 36, scale: 1, x: 0, y: 0 };
let scale = window.devicePixelRatio || 1;
let currentEmotion = "idle";
let emotionTimer = null;
const imageCache = new Map();

// Состояние физики
let angle = 0;
let angularVelocity = 0;
let dragging = false;
let dragMoved = false;
let pointerId = null;
let cursorX = 0;
let cursorY = 0;
let lastCursorX = 0;
let lastCursorY = 0;
let lastCursorTime = 0;
let velocityX = 0;
let velocityY = 0;
let prevVelocityX = 0;
let lastSpeed = 0;
let pressX = 0;
let pressY = 0;
let posX = 0;
let posY = 0;
let lastSetX = null;
let lastSetY = null;
let lastFrameTime = performance.now();
let rafId = null;

let bulbTimer = null;
let bulbText = "";
let reportedTop = -1;

// Встроенный SVG: антенна начинается примерно на 9 % высоты вьюпорта.
const FALLBACK_TOP_RATIO = 0.09;

// ---------------------------------------------------------------------------

async function init() {
  await refreshConfig();
  bindDrag();
  bindBulb();

  await listen("config-changed", async () => {
    imageCache.clear();
    reportedTop = -1;
    await refreshConfig();
    await setEmotion(currentEmotion, 0);
  });

  await listen("emotion-changed", (event) => {
    const { emotion, autoResetMs } = event.payload || {};
    setEmotion(emotion || "idle", autoResetMs ?? 2000);
  });

  await listen("clipboard-text", (event) => {
    if (typeof event.payload === "string" && event.payload.trim()) {
      showBulb(event.payload);
    }
  });

  window.addEventListener("keydown", (event) => {
    if (event.key === "Escape") {
      setEmotion("idle", 0);
    }
  });

  await setEmotion(emotions[0]?.id || "idle", 0);
}

async function refreshConfig() {
  try {
    config = await invoke("load_config");
  } catch {
    config = null;
  }
  emotions = normalizeEmotions(config?.character?.emotions);
  try {
    const m = await invoke("apply_overlay_geometry");
    applyMetrics(m);
  } catch {
    /* окно уже могло быть закрыто */
  }
  scale = metrics.scale || window.devicePixelRatio || 1;
  posX = metrics.x / scale;
  posY = metrics.y / scale;
}

function applyMetrics(m) {
  metrics = m;
  const root = document.documentElement;
  root.style.setProperty("--pet-size", `${m.size}px`);
  root.style.setProperty("--pad-side", `${m.side}px`);
  root.style.setProperty("--pad-top", `${m.top}px`);
  root.style.setProperty("--pad-bottom", `${m.bottom}px`);
}

async function getEmotionImage(emotion) {
  if (imageCache.has(emotion)) return imageCache.get(emotion);
  let data = null;
  try {
    data = await invoke("get_emotion_image", { emotion });
  } catch {
    data = null;
  }
  imageCache.set(emotion, data || null);
  return data || null;
}

async function renderEmotion(emotion) {
  let data = await getEmotionImage(emotion);
  if (!data) {
    const idleId = emotions.find((item) => item.id === "idle")?.id;
    if (idleId && idleId !== emotion) data = await getEmotionImage(idleId);
  }
  if (data) {
    host.innerHTML = `<img src="${data}" alt="${emotion}" draggable="false" />`;
  } else {
    host.innerHTML = mascotSVG(emotion);
  }
}

/**
 * Находит долю высоты спрайта, на которой начинаются видимые пиксели.
 * Нужна, чтобы пузырь чата висел над макушкой, а не над прозрачным отступом PNG.
 */
async function measureVisualTop(emotion) {
  const fallback = { ratio: FALLBACK_TOP_RATIO, aspect: 1 };
  const data = await getEmotionImage(emotion);
  if (!data || data.startsWith("data:image/svg")) return fallback;
  try {
    const img = await loadImage(data);
    const naturalWidth = img.naturalWidth || img.width;
    const naturalHeight = img.naturalHeight || img.height;
    if (!naturalWidth || !naturalHeight) return fallback;

    const canvasWidth = Math.min(180, naturalWidth);
    const canvasHeight = Math.max(
      1,
      Math.round((naturalHeight * canvasWidth) / naturalWidth)
    );
    const canvas = document.createElement("canvas");
    canvas.width = canvasWidth;
    canvas.height = canvasHeight;
    const ctx = canvas.getContext("2d", { willReadFrequently: true });
    ctx.imageSmoothingEnabled = true;
    ctx.drawImage(img, 0, 0, canvasWidth, canvasHeight);
    const { data: pixels } = ctx.getImageData(0, 0, canvasWidth, canvasHeight);

    for (let y = 0; y < canvasHeight; y += 1) {
      for (let x = 0; x < canvasWidth; x += 1) {
        if (pixels[(y * canvasWidth + x) * 4 + 3] > 8) {
          return {
            ratio: clamp(y / canvasHeight, 0, 1),
            aspect: naturalWidth / naturalHeight,
          };
        }
      }
    }
  } catch {
    /* измерение недоступно — используем запасное значение */
  }
  return fallback;
}

async function reportSpriteMetrics(emotion = currentEmotion) {
  const { ratio, aspect } = await measureVisualTop(emotion);
  // object-fit: contain — для широких картинок сверху и снизу остаётся поля.
  const displayHeight =
    aspect >= 1 ? metrics.size / Math.max(1, aspect) : metrics.size;
  const letterbox = (metrics.size - displayHeight) / 2;
  const offset = Math.round(
    (metrics.top + letterbox + ratio * displayHeight) * scale
  );
  if (offset === reportedTop) return;
  reportedTop = offset;
  try {
    await invoke("set_sprite_metrics", { offsetY: offset });
  } catch {
    /* окно ещё не готово */
  }
}

async function setEmotion(emotion, autoResetMs = 2000) {
  const ids = emotions.map((item) => item.id);
  const idleId = ids.includes("idle") ? "idle" : ids[0];
  const next = ids.includes(emotion) ? emotion : idleId;
  clearTimeout(emotionTimer);
  currentEmotion = next;
  await renderEmotion(next);
  await reportSpriteMetrics(next);

  if (next !== idleId && autoResetMs > 0) {
    emotionTimer = setTimeout(() => {
      setEmotion(idleId, 0);
    }, autoResetMs);
  }
}

// ---------------------------------------------------------------------------
// Пипетка / лампочка буфера обмена
// ---------------------------------------------------------------------------

function showBulb(text) {
  bulbText = text;
  bulb.hidden = false;
  clearTimeout(bulbTimer);
  bulbTimer = setTimeout(() => {
    bulb.hidden = true;
    bulbText = "";
  }, 5000);
}

function bindBulb() {
  bulb.addEventListener("click", async (event) => {
    event.stopPropagation();
    const text = bulbText;
    bulb.hidden = true;
    bulbText = "";
    clearTimeout(bulbTimer);
    if (!text) return;
    try {
      await invoke("offer_clipboard", { text });
    } catch {
      /* чат недоступен */
    }
  });
}

// ---------------------------------------------------------------------------
// Физика маятника и перетаскивание за макушку
// ---------------------------------------------------------------------------

function pivot() {
  return {
    x: metrics.side + metrics.size / 2,
    y: metrics.top + metrics.size * GRAB_PIVOT_Y_RATIO,
  };
}

function bindDrag() {
  host.addEventListener("pointerdown", onPointerDown);
  window.addEventListener("pointermove", onPointerMove);
  window.addEventListener("pointerup", onPointerUp);
  window.addEventListener("pointercancel", onPointerUp);

  host.addEventListener("contextmenu", (event) => {
    event.preventDefault();
    invoke("show_hub").catch(() => {});
  });
}

function onPointerDown(event) {
  if (event.button !== 0) return;
  event.preventDefault();
  pointerId = event.pointerId;
  try {
    host.setPointerCapture(pointerId);
  } catch {
    /* не критично */
  }

  dragging = true;
  dragMoved = false;
  pressX = event.screenX;
  pressY = event.screenY;
  cursorX = event.screenX;
  cursorY = event.screenY;
  lastCursorX = cursorX;
  lastCursorY = cursorY;
  lastCursorTime = performance.now();
  velocityX = 0;
  velocityY = 0;
  prevVelocityX = 0;
  lastSpeed = 0;
  lastSetX = null;
  lastSetY = null;
  lastFrameTime = performance.now();

  const p = pivot();
  posX = cursorX - p.x;
  posY = cursorY - p.y;
  startRaf();
}

function onPointerMove(event) {
  if (!dragging) return;
  cursorX = event.screenX;
  cursorY = event.screenY;

  if (!dragMoved) {
    const distance = Math.hypot(cursorX - pressX, cursorY - pressY);
    if (distance >= 4) {
      dragMoved = true;
      host.classList.add("dragging");
    }
  }
  if (!dragMoved) return;

  const now = performance.now();
  const dt = Math.max(0.004, (now - lastCursorTime) / 1000);
  const instantVx = (cursorX - lastCursorX) / dt;
  const instantVy = (cursorY - lastCursorY) / dt;
  velocityX = velocityX * 0.55 + instantVx * 0.45;
  velocityY = velocityY * 0.55 + instantVy * 0.45;
  lastSpeed = Math.hypot(velocityX, velocityY);
  lastCursorX = cursorX;
  lastCursorY = cursorY;
  lastCursorTime = now;
}

function onPointerUp(event) {
  if (!dragging || (event.pointerId !== undefined && event.pointerId !== pointerId)) {
    return;
  }
  dragging = false;
  host.classList.remove("dragging");
  if (pointerId !== null) {
    try {
      host.releasePointerCapture(pointerId);
    } catch {
      /* не критично */
    }
  }
  pointerId = null;

  if (!dragMoved) {
    invoke("toggle_chat").catch(() => {});
    return;
  }

  const now = performance.now();
  const recent = now - lastCursorTime < 120;
  const throwSpeed = recent ? lastSpeed : 0;

  invoke("save_position", {
    x: Math.round(posX * scale),
    y: Math.round(posY * scale),
  }).catch(() => {});

  if (throwSpeed >= THROW_SPEED_THRESHOLD) {
    const direction = velocityX >= 0 ? 1 : -1;
    angularVelocity += direction * 7.5;
    setEmotion("angry", 2000);
  }
  startRaf();
}

function startRaf() {
  if (rafId !== null) return;
  lastFrameTime = performance.now();
  rafId = requestAnimationFrame(tick);
}

function moveWindow() {
  const x = Math.round(posX * scale);
  const y = Math.round(posY * scale);
  if (x === lastSetX && y === lastSetY) return;
  lastSetX = x;
  lastSetY = y;
  win.setPosition(new PhysicalPosition(x, y)).catch(() => {});
}

function tick(now) {
  const dt = clamp((now - lastFrameTime) / 1000, 0.004, 0.05);
  lastFrameTime = now;

  if (dragging && dragMoved) {
    const p = pivot();
    const targetX = cursorX - p.x;
    const targetY = cursorY - p.y;
    const lerp = 1 - Math.exp(-22 * dt);
    posX += (targetX - posX) * lerp;
    posY += (targetY - posY) * lerp;
    moveWindow();

    const targetAngle = clamp(velocityX * 0.022, -38, 38);
    const accelerationX = (velocityX - prevVelocityX) / dt;
    prevVelocityX = velocityX;
    const impulse = clamp(accelerationX * 0.015, -420, 420);
    const angularAcceleration =
      130 * (targetAngle - angle) - 11.5 * angularVelocity + impulse;
    angularVelocity += angularAcceleration * dt;
  } else {
    const angularAcceleration = -160 * angle - 10.5 * angularVelocity;
    angularVelocity += angularAcceleration * dt;
  }

  angle = clamp(angle + angularVelocity * dt, -48, 48);
  rotator.style.transform = `rotate(${angle.toFixed(2)}deg)`;

  if (dragging || Math.abs(angle) > 0.05 || Math.abs(angularVelocity) > 0.1) {
    rafId = requestAnimationFrame(tick);
  } else {
    angle = 0;
    angularVelocity = 0;
    rotator.style.transform = "rotate(0deg)";
    rafId = null;
  }
}

init();
