import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { PhysicalPosition } from "@tauri-apps/api/dpi";
import { getCurrentWindow, currentMonitor, primaryMonitor } from "@tauri-apps/api/window";

import { agentEmotions, applyAppearance, clamp, getEmotionHitbox, getInstanceContext, loadImage, mascotSVG } from "./shared.js";

const win = getCurrentWindow();
const host = document.getElementById("spriteHost");
const rotator = document.getElementById("spriteRotate");
const bulb = document.getElementById("bulb");

const ctx = getInstanceContext();
const INSTANCE_ID = ctx.instanceId;

const GRAB_PIVOT_Y_RATIO = 0.15;
// Гравитация в 1.5 раза сильнее, чем в v1.2.0 (было 1500*0.55≈825): падение и остановка заметно бодрее.
const GRAVITY = 2250; // logical px/s^2
const GRAVITY_FACTOR = 1.0;
const AIR_DRAG = 0.55; // 1/s — экспоненциальное затухание скорости в полёте
const MAX_FLY_SPEED = 3200;
const LAND_SPEED = 110;
const LAND_VY_THRESHOLD = 160;
const FLOOR_RESTITUTION = 0.28; // отскок от «пола» над панелью задач
const WALL_RESTITUTION = 0.45; // отскок от боковых стенок монитора
const CEILING_RESTITUTION = 0.25; // отскок от воображаемого потолка (2 высоты экрана вверх)
const CEILING_HEIGHT_FACTOR = 2;
// Хитбокс по умолчанию (авто): меряется по альфе картинки при загрузке эмоции.
// Если пользователь обрезал хитбокс в хабе (background.crop) — используется он.
// SPRITE_BOTTOM_RATIO оставлен только как fallback для SVG-маскота без растра.
const SPRITE_BOTTOM_RATIO = 0.92;
const HITBOX_ALPHA_THRESHOLD = 8;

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
let floorY = null; // logical Y верха окна, когда видимый низ спрайта касается пола над треем
let workBounds = null; // {x,y,w,h} logical — рабочая область монитора (без панели задач)
let monitorBounds = null; // {x,y,w,h} logical — весь монитор
let ceilingY = null; // logical Y потолка: верх рабочей области минус 2 высоты экрана
let lastSetX = null;
let lastSetY = null;
let lastFrameTime = performance.now();
let rafId = null;
let lastTransform = "";

let bulbTimer = null;
let bulbText = "";
let reportedTop = -1;
// Активный хитбокс текущего спрайта в долях картинки (0..1): {left, top, right, bottom}.
let activeHitbox = { left: 0, top: 0, right: 1, bottom: SPRITE_BOTTOM_RATIO };
let activeAspect = 1;
let hitboxCache = new Map();

const FALLBACK_TOP_RATIO = 0.09;

// Пока WebView меняет размер и измеряет спрайт, оставляем только последнее обновление.
let refreshing = false;
let refreshPending = false;
async function queueConfigRefresh() {
  refreshPending = true;
  if (refreshing) return;
  refreshing = true;
  try {
    while (refreshPending) {
      refreshPending = false;
      try {
        imageCache.clear();
        hitboxCache.clear();
        reportedTop = -1;
        await refreshConfig();
        if (!refreshPending) await setEmotion(currentEmotion, 0);
      } catch (error) {
        console.error("Не удалось обновить окно персонажа", error);
      }
    }
  } finally {
    refreshing = false;
  }
}

async function init() {
  await refreshConfig();
  bindDrag();
  bindBulb();

  await listen("config-changed", queueConfigRefresh);

  await listen("sprite-mask", (event) => {
    const rects = event.payload && event.payload.rects;
    maskRects = Array.isArray(rects) ? rects : [];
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

function windowHeightLogical() {
  return metrics.height || metrics.top + metrics.size + metrics.bottom;
}

function spriteBottomOffsetLogical() {
  // Смещение от верха окна до видимого низа ХИТБОКСА текущего спрайта.
  // object-fit: contain сплющивает картинку в квадрат size×size — считаем с letterbox.
  const box = activeHitbox || { top: 0, bottom: SPRITE_BOTTOM_RATIO };
  const aspect = activeAspect || 1;
  const displayH = aspect >= 1 ? metrics.size / Math.max(1, aspect) : metrics.size;
  const letterbox = (metrics.size - displayH) / 2;
  return metrics.top + letterbox + box.bottom * displayH;
}

function spriteHitboxHorizontalLogical() {
  // Горизонтальные границы хитбокса в logical px относительно левого верха окна.
  const box = activeHitbox || { left: 0, right: 1 };
  const aspect = activeAspect || 1;
  const displayW = aspect < 1 ? metrics.size * aspect : metrics.size;
  // object-fit: contain по центру: для широких картинок displayW = size, поля по бокам нет;
  // для узких (aspect < 1) картинка уже квадрата и центрируется.
  const offsetX = metrics.side + (metrics.size - displayW) / 2;
  return {
    left: offsetX + box.left * displayW,
    right: offsetX + box.right * displayW,
    width: (box.right - box.left) * displayW,
    displayW,
  };
}

function spriteHitboxTopLogical() {
  const box = activeHitbox || { top: 0 };
  const aspect = activeAspect || 1;
  const displayH = aspect >= 1 ? metrics.size / Math.max(1, aspect) : metrics.size;
  const letterbox = (metrics.size - displayH) / 2;
  return metrics.top + letterbox + box.top * displayH;
}

function computeBoundsFromMetrics() {
  if (!metrics.workWidth) return false;
  const sf = metrics.scale || scale || 1;
  workBounds = {
    x: metrics.workX / sf,
    y: metrics.workY / sf,
    w: metrics.workWidth / sf,
    h: metrics.workHeight / sf,
  };
  monitorBounds = {
    x: (metrics.monitorX ?? metrics.workX) / sf,
    y: (metrics.monitorY ?? metrics.workY) / sf,
    w: (metrics.monitorWidth ?? metrics.workWidth) / sf,
    h: (metrics.monitorHeight ?? metrics.workHeight) / sf,
  };
  floorY = workBounds.y + workBounds.h - spriteBottomOffsetLogical();
  ceilingY = workBounds.y - CEILING_HEIGHT_FACTOR * monitorBounds.h;
  return true;
}

async function refreshFloor() {
  const m = await getMonitor();
  if (!m) { if (!computeBoundsFromMetrics()) { floorY = null; } return; }
  const sf = m.scaleFactor || scale || 1;
  const wa = m.workArea;
  workBounds = {
    x: wa.position.x / sf,
    y: wa.position.y / sf,
    w: wa.size.width / sf,
    h: wa.size.height / sf,
  };
  monitorBounds = {
    x: m.position.x / sf,
    y: m.position.y / sf,
    w: m.size.width / sf,
    h: m.size.height / sf,
  };
  floorY = workBounds.y + workBounds.h - spriteBottomOffsetLogical();
  ceilingY = workBounds.y - CEILING_HEIGHT_FACTOR * monitorBounds.h;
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
  computeBoundsFromMetrics();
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
  // Размер окна изменился — Rust пересоберёт маску по новым метрикам, а оверлей
  // перешлёт силуэт после замера (reportSpriteMetrics).
  maskRects = null;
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

async function measureHitbox(emotion) {
  // Кэш по эмоции: картинки не меняются внутри сессии без config-changed.
  if (hitboxCache.has(emotion)) return hitboxCache.get(emotion);
  const fallback = { box: { left: 0, top: FALLBACK_TOP_RATIO, right: 1, bottom: SPRITE_BOTTOM_RATIO }, aspect: 1, rowRuns: null, sampleW: 0, sampleH: 0, hasCustomCrop: false };
  let result = fallback;
  try {
    const data = await getEmotionImage(emotion);
    if (data && !data.startsWith("data:image/svg")) {
      const img = await loadImage(data);
      const nw = img.naturalWidth || img.width;
      const nh = img.naturalHeight || img.height;
      if (nw && nh) {
        const cw = Math.min(200, nw);
        const ch = Math.max(1, Math.round((nh * cw) / nw));
        const canvas = document.createElement("canvas");
        canvas.width = cw; canvas.height = ch;
        const cctx = canvas.getContext("2d", { willReadFrequently: true });
        cctx.imageSmoothingEnabled = true;
        cctx.drawImage(img, 0, 0, cw, ch);
        const { data: px } = cctx.getImageData(0, 0, cw, ch);
        let minX = cw, maxX = -1, minY = ch, maxY = -1;
        // Прогоны непрозрачных пикселей по каждой строке сэмпла — из них Rust собирает
        // единую маску (регион + hit-test). Один bbox оставлял мёртвыми
        // углы и промежутки между рукой/ногой/телом внутри прямоугольника картинки.
        const rowRuns = new Array(ch);
        for (let y = 0; y < ch; y++) {
          const runs = [];
          let runStart = -1;
          for (let x = 0; x < cw; x++) {
            if (px[(y * cw + x) * 4 + 3] > HITBOX_ALPHA_THRESHOLD) {
              if (x < minX) minX = x;
              if (x > maxX) maxX = x;
              if (y < minY) minY = y;
              if (y > maxY) maxY = y;
              if (runStart < 0) runStart = x;
            } else if (runStart >= 0) {
              runs.push([runStart, x]);
              runStart = -1;
            }
          }
          if (runStart >= 0) runs.push([runStart, cw]);
          rowRuns[y] = runs;
        }
        if (maxX >= minX && maxY >= minY) {
          result = {
            box: {
              left: minX / cw,
              top: minY / ch,
              right: (maxX + 1) / cw,
              bottom: (maxY + 1) / ch,
            },
            aspect: nw / nh,
            rowRuns,
            sampleW: cw,
            sampleH: ch,
            hasCustomCrop: false,
          };
        } else {
          result = { box: fallback.box, aspect: nw / nh, rowRuns, sampleW: cw, sampleH: ch, hasCustomCrop: false };
        }
      }
    }
  } catch {}
  // Пользовательская обрезка из хаба перекрывает авто-замер: для неё регион — её bbox.
  const custom = getEmotionHitbox(config, INSTANCE_ID, emotion);
  if (custom) result = { ...result, box: custom, hasCustomCrop: true };
  hitboxCache.set(emotion, result);
  return result;
}

// Активный замер с прогонами уходит в Rust целиком (reportSpriteMetrics → reportSilhouette).

async function reportSpriteMetrics(emotion = currentEmotion) {
  const measure = await measureHitbox(emotion);
  const { box, aspect } = measure;
  activeHitbox = box;
  activeAspect = aspect || 1;
  // Пол/потолок зависят от хитбокса текущей эмоции — пересчитываем сразу.
  if (workBounds && monitorBounds) {
    floorY = workBounds.y + workBounds.h - spriteBottomOffsetLogical();
    ceilingY = workBounds.y - CEILING_HEIGHT_FACTOR * monitorBounds.h;
  }
  const offset = Math.round(spriteHitboxTopLogical() * scale);
  if (offset !== reportedTop) {
    reportedTop = offset;
    try { await invoke("set_sprite_metrics", { offsetY: offset, instanceId: INSTANCE_ID }); } catch {}
  }
  maskRects = null; // маска прошлой эмоции больше не действует
  await reportSilhouette(measure);
  reportMaskState();
}
let hitboxHeld = false;
// Единая маска попадания от Rust (логические px окна): повёрнутый силуэт + лампочка.
// Событие sprite-mask приходит при каждой пересборке маски (угол/масштаб/эмоция/лампочка)
// — та же геометрия, по которой нативно работают WM_NCHITTEST и WS_EX_TRANSPARENT-watcher.
let maskRects = null;

function displayRectLogical() {
  const aspect = activeAspect || 1;
  const displayW = aspect < 1 ? metrics.size * aspect : metrics.size;
  const displayH = aspect >= 1 ? metrics.size / Math.max(1, aspect) : metrics.size;
  return {
    x: metrics.side + (metrics.size - displayW) / 2,
    y: metrics.top + (metrics.size - displayH) / 2,
    w: displayW,
    h: displayH,
  };
}

/** Силуэт текущей эмоции в Rust: прогоны альфы либо прямоугольник обрезки/фолбэка.
 * Из силуэта, угла и масштаба Rust пересобирает единую маску — и регион отрисовки,
 * и hit-test строятся из одной геометрии, а не из двух расходящихся границ. */
async function reportSilhouette(measure) {
  const disp = displayRectLogical();
  const hasRaster = Boolean(measure.rowRuns && measure.sampleW > 0);
  const rawRuns =
    hasRaster && !measure.hasCustomCrop
      ? (measure.rowRuns || []).map((row) => (row || []).flatMap(([a, b]) => [a / measure.sampleW, b / measure.sampleW]))
      : [];
  // Альфа вся прозрачна (битая картинка) — как и раньше, падаем в bbox:
  // пустая маска сделала бы персонажа полностью неинтерактивным.
  const hasOpaqueRuns = rawRuns.some((row) => row.length > 0);
  const runs = hasOpaqueRuns ? rawRuns : [];
  // Пользовательская обрезка из хаба и SVG-фолбэк — прямоугольник в нормализованных
  // координатах картинки; он перекрывает прогоны альфы на стороне Rust.
  const rect = measure.hasCustomCrop
    ? [measure.box.left, measure.box.top, measure.box.right, measure.box.bottom]
    : hasRaster && hasOpaqueRuns
      ? null
      : [0, FALLBACK_TOP_RATIO, 1, SPRITE_BOTTOM_RATIO];
  try {
    await invoke("set_sprite_silhouette", {
      instanceId: INSTANCE_ID,
      display: [disp.x, disp.y, disp.w, disp.h],
      sampleW: measure.sampleW || 1,
      sampleH: measure.sampleH || 1,
      runs,
      rect,
    });
  } catch {}
}

/** Угол, лампочка, позиция и захват в Rust: из них и последнего силуэта
 * пересобирается маска (пересборка внутри дедуплицируется по корзине угла/масштаба). */
function reportMaskState() {
  invoke("set_hitbox_metrics", {
    instanceId: INSTANCE_ID,
    winX: Math.round(posX * scale),
    winY: Math.round(posY * scale),
    held: hitboxHeld,
    angle,
    bulbVisible: !bulb.hidden,
  }).catch(() => {});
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
  // Регион/маска должны получить прямоугольник лампочки сразу при появлении...
  reportMaskState();
  clearTimeout(bulbTimer);
  bulbTimer = setTimeout(() => {
    bulb.hidden = true; bulbText = "";
    // ...и потерять его при скрытии, иначе над головой останется мёртвая зона.
    reportMaskState();
  }, 5000);
}

function bindBulb() {
  bulb.addEventListener("click", async (event) => {
    event.stopPropagation();
    const text = bulbText;
    bulb.hidden = true; bulbText = ""; clearTimeout(bulbTimer);
    reportMaskState();
    if (!text) return;
    try { await invoke("offer_clipboard", { text, instanceId: INSTANCE_ID }); } catch {}
  });
}

function pivot() {
  // Точка захвата/вращения — верх хитбокса текущей эмоции, а не середина окна:
  // перетаскивание ощущается за видимую «макушку», даже если авто-хитбокс обрезан.
  return { x: metrics.side + metrics.size / 2, y: spriteHitboxTopLogical() + (activeHitbox?.top !== undefined ? 0 : metrics.size * GRAB_PIVOT_Y_RATIO) };
}

function pointInHitbox(clientX, clientY) {
  // Единая маска от Rust — та же геометрия, по которой нативно решают
  // WM_NCHITTEST и watcher: клик по выступающей части повёрнутого спрайта доходит.
  if (maskRects) {
    return maskRects.some(([l, t, r, b]) => clientX >= l && clientX < r && clientY >= t && clientY < b);
  }
  // Маски ещё нет (старт/смена эмоции): неповёрнутая рамка хитбокса.
  const hb = spriteHitboxHorizontalLogical();
  const top = spriteHitboxTopLogical();
  const bottom = spriteBottomOffsetLogical();
  return clientX >= hb.left && clientX <= hb.right && clientY >= top && clientY <= bottom;
}

function bindDrag() {
  // Слушаем pointerdown на всём окне: клик засчитывается только внутри хитбокса (pointInHitbox).
  // Stage/anchor/host при этом pointer-events:none всегда — прозрачная область окна
  // пропускает клики дальше в Windows, а не перехватывает их (WebView2 hit-test).
  window.addEventListener("pointerdown", onPointerDown);
  window.addEventListener("pointermove", onPointerMove);
  window.addEventListener("pointerup", onPointerUp);
  window.addEventListener("pointercancel", cancelDrag);
  window.addEventListener("blur", cancelDrag);
  window.addEventListener("contextmenu", (event) => {
    if (!pointInHitbox(event.clientX, event.clientY)) return;
    event.preventDefault(); invoke("show_hub").catch(() => {});
  });
}

function onPointerDown(event) {
  if (event.button !== 0) return;
  // Клик вне хитбокса игнорируем полностью — прозрачные поля окна кликабельны для окон под ним.
  // Исключение: лампочка буфера (.bulb) — она сидит над хитбоксом и должна быть кликабельной.
  const onBulb = event.target && (event.target === bulb || bulb.contains(event.target));
  if (!onBulb && !pointInHitbox(event.clientX, event.clientY)) return;
  if (onBulb) return; // обработчик клика лампочки сделает всё сам
  event.preventDefault();
  pointerId = event.pointerId;
  // Захват на одном элементе (host): и установка, и освобождение — window не участвует.
  try { host.setPointerCapture?.(pointerId); } catch {}
  dragging = true; flying = false; landedAngryPending = false;
  hitboxHeld = true;
  reportMaskState();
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

/** Освобождение захвата: один pointerId на одном элементе (host). */
function releasePointerCaptureSafe(id) {
  if (id === null || id === undefined) return;
  try { if (host.hasPointerCapture?.(id)) host.releasePointerCapture(id); } catch {}
}

/** Отмена захвата (pointercancel/потеря фокуса): без броска и без открытия чата.
 * Позиция к этому моменту могла сместиться — сохраняем её без броска. */
function cancelDrag() {
  if (!dragging) return;
  dragging = false;
  hitboxHeld = false;
  reportMaskState();
  host.classList.remove("dragging");
  releasePointerCaptureSafe(pointerId);
  pointerId = null;
  velX = 0; velY = 0; lastSpeed = 0;
  flyVX = 0; flyVY = 0;
  dragMoved = false;
  savePos();
  startRaf();
}

function onPointerUp(event) {
  if (!dragging || (event.pointerId !== undefined && event.pointerId !== pointerId)) return;
  dragging = false;
  hitboxHeld = false;
  reportMaskState();
  host.classList.remove("dragging");
  releasePointerCaptureSafe(pointerId);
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
  if (!flying) savePos(); // отпускание без броска: позиция сохраняется сразу, а не только из land()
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
  // Позицию в Rust (для фолбэка hit-test) шлёт reportMaskState из tick на каждом кадре движения.
}

function savePos() {
  invoke("save_position", { x: Math.round(posX * scale), y: Math.round(posY * scale), agentId: INSTANCE_ID }).catch(() => {});
}

async function land() {
  flying = false;
  flyVX = 0; flyVY = 0;
  if (floorY !== null) posY = floorY;
  hitboxHeld = false;
  moveWindow();
  reportMaskState();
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
    // Реалистичная физика полёта: гравитация (×1.5 от v1.2.0) + сопротивление воздуха.
    flyVY += GRAVITY * GRAVITY_FACTOR * dt;
    const dragK = Math.exp(-AIR_DRAG * dt);
    flyVX *= dragK;
    flyVY *= dragK;
    flyVX = clamp(flyVX, -MAX_FLY_SPEED, MAX_FLY_SPEED);
    flyVY = clamp(flyVY, -MAX_FLY_SPEED, MAX_FLY_SPEED);
    posX += flyVX * dt;
    posY += flyVY * dt;

    let landedNow = false;
    const hb = spriteHitboxHorizontalLogical();

    // Стены монитора: отталкивается ВИДИМЫЙ хитбокс, а не прозрачные поля окна —
    // агент может частично уехать за край прозрачной частью картинки.
    if (monitorBounds) {
      const wallL = monitorBounds.x;
      const wallR = monitorBounds.x + monitorBounds.w;
      if (posX + hb.left < wallL) {
        posX = wallL - hb.left;
        if (flyVX < 0) { flyVX = -flyVX * WALL_RESTITUTION; angularVelocity += clamp(flyVX * 0.002, -3, 3); }
      } else if (posX + hb.right > wallR) {
        posX = wallR - hb.right;
        if (flyVX > 0) { flyVX = -flyVX * WALL_RESTITUTION; angularVelocity += clamp(flyVX * 0.002, -3, 3); }
      }
    }

    // Потолок: верх ХИТБОКСА упирается в потолок мира (~2 высоты экрана вверх) — подскок не ограничен
    // экраном, но и не улетает в бесконечность.
    if (ceilingY !== null && posY + spriteHitboxTopLogical() < ceilingY) {
      posY = ceilingY - spriteHitboxTopLogical();
      if (flyVY < 0) flyVY = -flyVY * CEILING_RESTITUTION;
    }

    // Пол: видимый низ спрайта бьётся о границу рабочей области (прямо над панелью задач/треем)
    // при любом разрешении и масштабе — границы пересчитываются из Monitor.workArea.
    if (floorY !== null && posY >= floorY) {
      posY = floorY;
      const impact = Math.abs(flyVY);
      if (impact > LAND_VY_THRESHOLD) {
        flyVY = -flyVY * FLOOR_RESTITUTION;
        angularVelocity += clamp(flyVX * 0.003, -4, 4);
        if (Math.abs(flyVY) < LAND_SPEED && Math.abs(flyVX) < LAND_SPEED) landedNow = true;
      } else {
        landedNow = true;
      }
    }

    moveWindow();
    if (landedNow) {
      land().catch(() => {});
    } else {
      const speed = Math.hypot(flyVX, flyVY);
      if (flying && speed < LAND_SPEED && floorY !== null && posY >= floorY - 1) land().catch(() => {});
    }
    angularVelocity += (-160 * angle - 10.5 * angularVelocity) * dt;
  } else {
    angularVelocity += (-160 * angle - 10.5 * angularVelocity) * dt;
  }

  angle = clamp(angle + angularVelocity * dt, -48, 48);
  const transform = `rotate(${angle.toFixed(2)}deg)`;
  if (transform !== lastTransform) {
    lastTransform = transform;
    rotator.style.transform = transform;
  }

  const settled = !dragging && !flying && Math.abs(angle) < 0.05 && Math.abs(angularVelocity) < 0.1;
  if (!settled) {
    // Угол/позиция меняются — маска в Rust обновляется каждым кадром движения;
    // пересборка внутри дедуплицируется по корзине угла.
    reportMaskState();
    rafId = requestAnimationFrame(tick);
  } else {
    angle = 0; angularVelocity = 0;
    if (lastTransform !== "rotate(0deg)") {
      lastTransform = "rotate(0deg)";
      rotator.style.transform = "rotate(0deg)";
    }
    rafId = null;
    // Качели остановились — финальная маска покоя: регион и hit-test из одной геометрии.
    reportMaskState();
    if (landedAngryPending && !flying && !dragging) { /* land() уже обработал */ }
  }
}

init();
