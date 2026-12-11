import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { PhysicalPosition } from "@tauri-apps/api/dpi";
import { getCurrentWindow, currentMonitor, primaryMonitor } from "@tauri-apps/api/window";

import { agentEmotions, applyAppearance, clamp, getInstanceContext, loadImage, mascotSVG } from "./shared.js";

const win = getCurrentWindow();
const host = document.getElementById("spriteHost");
const rotator = document.getElementById("spriteRotate");
const bulb = document.getElementById("bulb");

const ctx = getInstanceContext();
const INSTANCE_ID = ctx.instanceId;

const GRAB_PIVOT_Y_RATIO = 0.15;
const GRAVITY = 1500; // logical px/s^2
const AIR_DRAG = 0.6; // 1/s — экспоненциальное затухание скорости в полёте
const MAX_FLY_SPEED = 2600;
const LAND_SPEED = 90;
const LAND_VY_THRESHOLD = 120;

let config = null;
let emotions = agentEmotions(null, INSTANCE_ID);
let metrics = { size: 160, side: 48, top: 58, bottom: 36, scale: 1, x: 0, y: 0 };
let scale = window.devicePixelRatio || 1;
let currentEmotion = "idle";
let emotionTimer = null;
const imageCache = new Map();

// Состояние физики
let angle = 0;
let angularVelocity = 0;
let dragging = false;
let flying = false;
let dragMoved = false;
let landedAngryPending = false;
let pointerId = null;
let cursorX = 0;
let cursorY = 0;
let lastCursorX = 0;
let lastCursorY = 0;
let lastCursorTime = 0;
let velX = 0; // скорость курсора при перетаскивании (logical px/s)
let velY = 0;
let lastSpeed = 0;
let pressX = 0;
let pressY = 0;
let posX = 0; // logical px (screen coords of window top-left)
let posY = 0;
let flyVX = 0;
let flyVY = 0;
let floorY = null; // logical Y верха окна, когда персонаж «стоит» над треем
let lastSetX = null;
let lastSetY = null;
let lastFrameTime = performance.now();
let rafId = null;

let bulbTimer = null;
let bulbText = "";
let reportedTop = -1;

const FALLBACK_TOP_RATIO = 0.09;

async function init() {
  await refreshConfig();
  bindDrag();
  bindBulb();

  await listen("config-changed", async () => {
    imageCache.clear();
    reportedTop = -1;
    await refreshFloor();
    await refreshConfig();
    await setEmotion(currentEmotion, 0);
  });

  await listen("emotion-changed", (event) => {
    const { emotion, autoResetMs } = event.payload || {};
    if (!dragging && !flying) setEmotion(emotion || "idle", autoResetMs ?? 2000);
  });

  await listen("clipboard-text", (event) => {
    if (typeof event.payload === "string" && event.payload.trim()) showBulb(event.payload);
  });

  window.addEventListener("keydown", (event) => {
    if (event.key === "Escape") setEmotion("idle", 0);
  });

  await setEmotion(emotions[0]?.id || "idle", 0);
}

async function getMonitor() {
  try { const m = await currentMonitor(); if (m) return m; } catch {}
  try { return await primaryMonitor(); } catch { return null; }
}

async function refreshFloor() {
  const m = await getMonitor();
  if (!m) { floorY = null; return; }
  const sf = m.scaleFactor || scale || 1;
  const wa = m.workArea;
  const workTop = wa.position.y / sf;
  const workH = wa.size.height / sf;
  const winH = metrics.height || metrics.top + metrics.size + metrics.bottom;
  floorY = workTop + workH - winH;
}

async function refreshConfig() {
  try { config = await invoke("load_config"); } catch { config = null; }
  emotions = agentEmotions(config, INSTANCE_ID);
  applyAppearance(config?.appearance);
  try {
    const m = await invoke("apply_overlay_geometry", { instanceId: INSTANCE_ID });
    applyMetrics(m);
  } catch {}
  scale = metrics.scale || window.devicePixelRatio || 1;
  posX = metrics.x / scale;
  posY = metrics.y / scale;
  await refreshFloor();
  if (floorY !== null) posY = Math.min(posY, floorY);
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
  try { data = await invoke("get_emotion_image", { emotion, agentId: INSTANCE_ID }); } catch { data = null; }
  imageCache.set(emotion, data || null);
  return data || null;
}

async function renderEmotion(emotion) {
  let data = await getEmotionImage(emotion);
  if (!data) {
    const idleId = emotions.find((i) => i.id === "idle")?.id;
    if (idleId && idleId !== emotion) data = await getEmotionImage(idleId);
  }
  host.innerHTML = data ? `<img src="${data}" alt="${emotion}" draggable="false" />` : mascotSVG(emotion);
}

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
    const canvasHeight = Math.max(1, Math.round((naturalHeight * canvasWidth) / naturalWidth));
    const canvas = document.createElement("canvas");
    canvas.width = canvasWidth; canvas.height = canvasHeight;
    const cctx = canvas.getContext("2d", { willReadFrequently: true });
    cctx.imageSmoothingEnabled = true;
    cctx.drawImage(img, 0, 0, canvasWidth, canvasHeight);
    const { data: pixels } = cctx.getImageData(0, 0, canvasWidth, canvasHeight);
    for (let y = 0; y < canvasHeight; y++) {
      for (let x = 0; x < canvasWidth; x++) {
        if (pixels[(y * canvasWidth + x) * 4 + 3] > 8) return { ratio: clamp(y / canvasHeight, 0, 1), aspect: naturalWidth / naturalHeight };
      }
    }
  } catch {}
  return fallback;
}

async function reportSpriteMetrics(emotion = currentEmotion) {
  const { ratio, aspect } = await measureVisualTop(emotion);
  const displayHeight = aspect >= 1 ? metrics.size / Math.max(1, aspect) : metrics.size;
  const letterbox = (metrics.size - displayHeight) / 2;
  const offset = Math.round((metrics.top + letterbox + ratio * displayHeight) * scale);
  if (offset === reportedTop) return;
  reportedTop = offset;
  try { await invoke("set_sprite_metrics", { offsetY: offset, instanceId: INSTANCE_ID }); } catch {}
}

async function setEmotion(emotion, autoResetMs = 2000) {
  const ids = emotions.map((i) => i.id);
  const idleId = ids.includes("idle") ? "idle" : ids[0];
  const next = ids.includes(emotion) ? emotion : idleId;
  clearTimeout(emotionTimer);
  currentEmotion = next;
  await renderEmotion(next);
  await reportSpriteMetrics(next);
  if (next !== idleId && autoResetMs > 0) {
    emotionTimer = setTimeout(() => setEmotion(idleId, 0), autoResetMs);
  }
}

function showBulb(text) {
  bulbText = text; bulb.hidden = false;
  clearTimeout(bulbTimer);
  bulbTimer = setTimeout(() => { bulb.hidden = true; bulbText = ""; }, 5000);
}

function bindBulb() {
  bulb.addEventListener("click", async (event) => {
    event.stopPropagation();
    const text = bulbText;
    bulb.hidden = true; bulbText = ""; clearTimeout(bulbTimer);
    if (!text) return;
    try { await invoke("offer_clipboard", { text, instanceId: INSTANCE_ID }); } catch {}
  });
}

function pivot() {
  return { x: metrics.side + metrics.size / 2, y: metrics.top + metrics.size * GRAB_PIVOT_Y_RATIO };
}

function bindDrag() {
  host.addEventListener("pointerdown", onPointerDown);
  window.addEventListener("pointermove", onPointerMove);
  window.addEventListener("pointerup", onPointerUp);
  window.addEventListener("pointercancel", onPointerUp);
  host.addEventListener("contextmenu", (event) => { event.preventDefault(); invoke("show_hub").catch(() => {}); });
}

function onPointerDown(event) {
  if (event.button !== 0) return;
  event.preventDefault();
  pointerId = event.pointerId;
  try { host.setPointerCapture(pointerId); } catch {}
  dragging = true; flying = false; landedAngryPending = false;
  dragMoved = false;
  pressX = event.screenX; pressY = event.screenY;
  cursorX = event.screenX; cursorY = event.screenY;
  lastCursorX = cursorX; lastCursorY = cursorY;
  lastCursorTime = performance.now();
  velX = 0; velY = 0; lastSpeed = 0; flyVX = 0; flyVY = 0;
  lastSetX = null; lastSetY = null;
  lastFrameTime = performance.now();
  const p = pivot();
  posX = cursorX - p.x; posY = cursorY - p.y;
  startRaf();
}

function onPointerMove(event) {
  if (!dragging) return;
  cursorX = event.screenX; cursorY = event.screenY;
  if (!dragMoved) {
    if (Math.hypot(cursorX - pressX, cursorY - pressY) >= 4) { dragMoved = true; host.classList.add("dragging"); }
  }
  if (!dragMoved) return;
  const now = performance.now();
  const dt = Math.max(0.004, (now - lastCursorTime) / 1000);
  const ivx = (cursorX - lastCursorX) / dt;
  const ivy = (cursorY - lastCursorY) / dt;
  velX = velX * 0.55 + ivx * 0.45;
  velY = velY * 0.55 + ivy * 0.45;
  lastSpeed = Math.hypot(velX, velY);
  lastCursorX = cursorX; lastCursorY = cursorY; lastCursorTime = now;
}

function onPointerUp(event) {
  if (!dragging || (event.pointerId !== undefined && event.pointerId !== pointerId)) return;
  dragging = false;
  host.classList.remove("dragging");
  if (pointerId !== null) { try { host.releasePointerCapture(pointerId); } catch {} }
  pointerId = null;

  if (!dragMoved) {
    invoke("toggle_chat", { instanceId: INSTANCE_ID }).catch(() => {});
    return;
  }

  const recent = performance.now() - lastCursorTime < 120;
  const throwSpeed = recent ? lastSpeed : 0;

  // Полёт: отпускаем с текущей скоростью курсора; гравитация тянет вниз к полу над треем.
  flyVX = clamp(velX || 0, -MAX_FLY_SPEED, MAX_FLY_SPEED);
  flyVY = clamp(velY || 0, -MAX_FLY_SPEED, MAX_FLY_SPEED);
  const hasThrow = throwSpeed > 60;
  flying = hasThrow && (Math.abs(flyVX) > 30 || Math.abs(flyVY) > 30);
  landedAngryPending = throwSpeed >= 450; // злится только после приземления, и только если реально швырнули
  if (flying) angularVelocity += clamp(flyVX * 0.004, -6, 6);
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
  lastSetX = x; lastSetY = y;
  win.setPosition(new PhysicalPosition(x, y)).catch(() => {});
}

function savePos() {
  invoke("save_position", { x: Math.round(posX * scale), y: Math.round(posY * scale), agentId: INSTANCE_ID }).catch(() => {});
}

async function land() {
  flying = false;
  flyVX = 0; flyVY = 0;
  if (floorY !== null) posY = floorY;
  moveWindow();
  savePos();
  if (landedAngryPending) {
    landedAngryPending = false;
    await setEmotion("angry", 2000);
  }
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
    const targetAngle = clamp(velX * 0.022, -38, 38);
    angularVelocity += (130 * (targetAngle - angle) - 11.5 * angularVelocity) * dt;
  } else if (flying) {
    // Гравитация + сопротивление воздуха: скорость постепенно затухает.
    flyVY += GRAVITY * dt * 0.55; // мягкая гравитация, чтобы полёт был плавным
    const dragK = Math.exp(-AIR_DRAG * dt);
    flyVX *= dragK;
    flyVY *= dragK;
    flyVX = clamp(flyVX, -MAX_FLY_SPEED, MAX_FLY_SPEED);
    flyVY = clamp(flyVY, -MAX_FLY_SPEED, MAX_FLY_SPEED);
    posX += flyVX * dt;
    posY += flyVY * dt;
    // Боковые границы монитора — мягкий отскок.
    if (floorY !== null) {
      // posY ограничен полом ниже; X не клампим жёстко, персонаж может улететь за край — вернём приземлением.
    }
    if (floorY !== null && posY >= floorY) {
      posY = floorY;
      const impact = Math.abs(flyVY);
      moveWindow();
      // Приземление: отскок слабее, если удар сильный — небольшой подскок.
      if (impact > LAND_VY_THRESHOLD) {
        flyVY = -flyVY * 0.22;
        flying = true;
        angularVelocity += clamp(flyVX * 0.003, -4, 4);
        // не приземляемся окончательно, пока есть вертикальная скорость/горизонталь
        if (Math.abs(flyVY) < LAND_SPEED && Math.abs(flyVX) < LAND_SPEED) {
          land().catch(() => {});
        }
      } else {
        land().catch(() => {});
      }
    } else {
      moveWindow();
    }
    // Если почти остановились в воздухе (бросок вверх с малой скоростью) — тоже «приземляемся» гравитацией.
    const speed = Math.hypot(flyVX, flyVY);
    if (flying && speed < LAND_SPEED && floorY !== null && posY >= floorY - 1) land().catch(() => {});
    angularVelocity += (-160 * angle - 10.5 * angularVelocity) * dt;
  } else {
    angularVelocity += (-160 * angle - 10.5 * angularVelocity) * dt;
  }

  angle = clamp(angle + angularVelocity * dt, -48, 48);
  rotator.style.transform = `rotate(${angle.toFixed(2)}deg)`;

  const settled = !dragging && !flying && Math.abs(angle) < 0.05 && Math.abs(angularVelocity) < 0.1;
  if (!settled) {
    rafId = requestAnimationFrame(tick);
  } else {
    angle = 0; angularVelocity = 0;
    rotator.style.transform = "rotate(0deg)";
    rafId = null;
    if (landedAngryPending && !flying && !dragging) { /* land() уже обработал */ }
  }
}

init();
