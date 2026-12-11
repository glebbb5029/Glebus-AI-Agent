import { invoke } from "@tauri-apps/api/core";
import { emitTo, listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";

import {
  clamp,
  debounce,
  extFromDataUrl,
  formatCost,
  formatTokens,
  isVectorOrAnimated,
  loadImage,
  mascotSVG,
  normalizeEmotions,
  showToast,
} from "./shared.js";

const $ = (id) => document.getElementById(id);

const UI = {
  sizeSlider: $("sizeSlider"),
  sizeValue: $("sizeValue"),
  sizePreviewHost: $("sizePreviewHost"),
  brandAvatar: $("brandAvatar"),
  startPetBtn: $("startPetBtn"),
  saveBtn: $("saveBtn"),
  exitBtn: $("exitBtn"),
  sessionIn: $("sessionIn"),
  sessionOut: $("sessionOut"),
  sessionCost: $("sessionCost"),
  sessionReset: $("sessionReset"),
  baseUrl: $("baseUrl"),
  apiKey: $("apiKey"),
  toggleKey: $("toggleKey"),
  keyHint: $("keyHint"),
  modelSelect: $("modelSelect"),
  newModel: $("newModel"),
  addModelBtn: $("addModelBtn"),
  removeModelBtn: $("removeModelBtn"),
  contextLimit: $("contextLimit"),
  inPrice: $("inPrice"),
  outPrice: $("outPrice"),
  emotionGrid: $("emotionGrid"),
  newEmotionName: $("newEmotionName"),
  addEmotionBtn: $("addEmotionBtn"),
  bgCanvas: $("bgCanvas"),
  bgImage: $("bgImage"),
  bgMascot: $("bgMascot"),
  bgPreviewHost: $("bgPreviewHost"),
  bgPreviewHint: $("bgPreviewHint"),
  applyBgBtn: $("applyBgBtn"),
  bgMode: $("bgMode"),
  bgColor: $("bgColor"),
  bgColorHex: $("bgColorHex"),
  pipetteBtn: $("pipetteBtn"),
  bgTolerance: $("bgTolerance"),
  bgToleranceValue: $("bgToleranceValue"),
  bgBand: $("bgBand"),
  bgBandValue: $("bgBandValue"),
  systemPrompt: $("systemPrompt"),
  grumpyMode: $("grumpyMode"),
  clipboardToggle: $("clipboardToggle"),
  privacyState: $("privacyState"),
  privacyModal: $("privacyModal"),
  privacyConfirm: $("privacyConfirm"),
  privacyCancel: $("privacyCancel"),
};

let config = null;
/** Секретный ключ, введённый вручную: живёт только в памяти этой сессии. */
let literalApiKey = "";
let emotions = normalizeEmotions(null);
let activeEmotion = emotions[0].id;
let pipetteActive = false;
let previewState = null;

/** @type {Record<string, {processed: string|null, original: string|null, ext: string}>} */
const images = {};

// ---------------------------------------------------------------------------
// Инициализация
// ---------------------------------------------------------------------------

async function init() {
  UI.brandAvatar.innerHTML = mascotSVG("idle");
  bindEvents();

  try {
    config = await invoke("load_config");
    applyConfigToUi(config);
    await loadAllImages();
    renderSizePreview();
    await renderBackgroundPreview();
    updateSession(config.session || {});
  } catch (error) {
    showToast(`Не удалось загрузить настройки: ${error}`, true);
  }

  if (config?.privacy?.clipboard_enabled) {
    invoke("set_clipboard_monitoring", { enabled: true }).catch(() => {});
  }

  await listen("usage-updated", (event) => updateSession(event.payload || {}));
}

function applyConfigToUi(cfg) {
  emotions = normalizeEmotions(cfg.character?.emotions);
  if (!emotions.some((item) => item.id === activeEmotion)) {
    activeEmotion = emotions[0].id;
  }
  for (const item of emotions) {
    if (!images[item.id]) images[item.id] = { processed: null, original: null, ext: "" };
  }
  buildEmotionCards();

  UI.baseUrl.value = cfg.api.base_url || "https://api.openai.com/v1";
  UI.apiKey.value = cfg.api.api_key || "";
  UI.contextLimit.value = cfg.api.context_limit ?? 16;
  UI.inPrice.value = cfg.api.input_price_per_1m ?? 0.15;
  UI.outPrice.value = cfg.api.output_price_per_1m ?? 0.6;
  renderModelSelect();

  const character = cfg.character || {};
  const size = clamp(Number(character.size) || 160, 80, 350);
  UI.sizeSlider.value = size;
  UI.sizeValue.textContent = `${size} px`;

  const bg = character.background || {};
  UI.bgMode.value = ["auto", "none", "manual"].includes(bg.mode) ? bg.mode : "auto";
  const color = (bg.key_color || "#FFFFFF").toUpperCase();
  UI.bgColor.value = color.toLowerCase();
  UI.bgColorHex.textContent = color;
  UI.bgTolerance.value = clamp(Number(bg.tolerance) || 24, 5, 100);
  UI.bgToleranceValue.textContent = UI.bgTolerance.value;
  UI.bgBand.value = clamp(Number(bg.edge_band) || 0, 0, 100);
  UI.bgBandValue.textContent = UI.bgBand.value;

  UI.systemPrompt.value = cfg.persona?.system_prompt || "";
  UI.grumpyMode.checked = Boolean(cfg.persona?.grumpy_mode);

  UI.clipboardToggle.checked = Boolean(cfg.privacy?.clipboard_enabled);
  UI.privacyState.textContent = UI.clipboardToggle.checked ? "включено" : "выключено";

  updateKeyHint();
}

function updateKeyHint() {
  const value = UI.apiKey.value.trim();
  if (!value) {
    UI.keyHint.innerHTML =
      'Секретный ключ не сохраняется в config.json. Для постоянного хранения укажите <code>env:ИМЯ</code>.';
  } else if (value.toLowerCase().startsWith("env:")) {
    const name = value.slice(4).trim() || "ИМЯ";
    UI.keyHint.innerHTML = `Ключ будет прочитан Rust-бэкендом из переменной окружения <code>${escapeHtml(
      name
    )}</code> при каждом запросе.`;
  } else {
    UI.keyHint.innerHTML =
      "Ключ хранится только в памяти этой сессии и не попадёт в config.json. Для постоянного хранения используйте <code>env:ИМЯ</code>.";
  }
}

async function loadAllImages() {
  await Promise.all(
    emotions.map(async (item) => {
      const emotion = item.id;
      let processed = null;
      let original = null;
      try {
        processed = await invoke("get_emotion_image", { emotion });
      } catch {
        processed = null;
      }
      try {
        original = await invoke("get_original_image", { emotion });
      } catch {
        original = null;
      }
      images[emotion] = {
        processed: processed || null,
        original: original || processed || null,
        ext: processed ? extFromDataUrl(processed) : "",
      };
      updateEmotionCard(emotion);
    })
  );
  renderSizePreview();
}

// ---------------------------------------------------------------------------
// Карточки эмоций и предпросмотр размера
// ---------------------------------------------------------------------------

function buildEmotionCards() {
  UI.emotionGrid.innerHTML = "";
  for (const emo of emotions) {
    const card = document.createElement("div");
    card.className = "emotion-card";
    card.dataset.emotion = emo.id;
    card.innerHTML = `
      <div class="emotion-thumb"><div class="thumb-content"></div></div>
      <input class="emotion-name-input" type="text" maxlength="32" spellcheck="false" title="Название эмоции — его использует нейросеть" />
      <div class="emotion-actions">
        <button class="btn mini ghost upload" type="button">Загрузить</button>
        <button class="btn mini ghost reset" type="button">Сброс</button>
        <button class="btn mini danger-icon remove" type="button" title="Удалить эмоцию">✕</button>
      </div>
    `;
    const nameInput = card.querySelector(".emotion-name-input");
    nameInput.value = emo.name;
    nameInput.addEventListener("click", (event) => event.stopPropagation());
    nameInput.addEventListener("change", () => renameEmotion(emo.id, nameInput.value));
    card.addEventListener("click", (event) => {
      if (event.target.closest(".emotion-actions") || event.target.closest(".emotion-name-input")) {
        return;
      }
      selectEmotion(emo.id);
    });
    card.querySelector(".upload").addEventListener("click", (event) => {
      event.stopPropagation();
      uploadImage(emo.id);
    });
    card.querySelector(".reset").addEventListener("click", (event) => {
      event.stopPropagation();
      resetImage(emo.id);
    });
    const removeBtn = card.querySelector(".remove");
    removeBtn.disabled = emo.id === "idle" || emotions.length <= 1;
    removeBtn.addEventListener("click", (event) => {
      event.stopPropagation();
      removeEmotion(emo.id);
    });
    UI.emotionGrid.appendChild(card);
    updateEmotionCard(emo.id);
  }
}

function updateEmotionCard(emotion) {
  const card = UI.emotionGrid.querySelector(`[data-emotion="${emotion}"]`);
  if (!card) return;
  const content = card.querySelector(".thumb-content");
  const info = images[emotion];
  if (info?.processed) {
    content.innerHTML = `<img src="${info.processed}" alt="${emotion}" />`;
  } else {
    content.innerHTML = mascotSVG(emotion);
  }
  card.classList.toggle("active", emotion === activeEmotion);
}

function selectEmotion(emotion) {
  if (!emotions.some((item) => item.id === emotion)) return;
  activeEmotion = emotion;
  for (const item of emotions) {
    UI.emotionGrid
      .querySelector(`[data-emotion="${item.id}"]`)
      ?.classList.toggle("active", item.id === activeEmotion);
  }
  renderSizePreview();
  renderBackgroundPreview();
}

function emotionName(id) {
  return emotions.find((item) => item.id === id)?.name || id;
}

function sanitizeEmotionName(value) {
  return String(value || "")
    .replace(/[\[\]]/g, " ")
    .replace(/\s+/g, " ")
    .trim()
    .slice(0, 32);
}

function uniqueEmotionId() {
  const used = new Set(emotions.map((item) => item.id));
  let index = 1;
  while (used.has(`emo${index}`)) index += 1;
  return `emo${index}`;
}

async function addEmotion() {
  const name = sanitizeEmotionName(UI.newEmotionName.value);
  if (!name) return;
  if (emotions.some((item) => item.name.toLowerCase() === name.toLowerCase())) {
    showToast("Эмоция с таким названием уже есть", true);
    return;
  }
  const id = uniqueEmotionId();
  emotions.push({ id, name });
  images[id] = { processed: null, original: null, ext: "" };
  if (!config.character) config.character = {};
  config.character.emotions = emotions;
  if (!config.character.images) config.character.images = {};
  config.character.images[id] = "";
  activeEmotion = id;
  UI.newEmotionName.value = "";
  buildEmotionCards();
  renderSizePreview();
  await renderBackgroundPreview();
  await saveConfig(true);
  showToast(`Эмоция «${name}» добавлена — загрузите для неё картинку`);
}

async function removeEmotion(id) {
  if (id === "idle" || emotions.length <= 1) return;
  const removed = emotions.find((item) => item.id === id);
  emotions = emotions.filter((item) => item.id !== id);
  delete images[id];
  config.character.emotions = emotions;
  if (config.character.images) delete config.character.images[id];
  if (activeEmotion === id) activeEmotion = emotions[0].id;
  try {
    await invoke("clear_emotion_image", { emotion: id });
  } catch {
    /* файла могло не быть */
  }
  buildEmotionCards();
  renderSizePreview();
  await renderBackgroundPreview();
  await saveConfig(true);
  showToast(`Эмоция «${removed?.name || id}» удалена`);
}

async function renameEmotion(id, value) {
  const emo = emotions.find((item) => item.id === id);
  if (!emo) return;
  const name = sanitizeEmotionName(value);
  if (!name) {
    buildEmotionCards();
    return;
  }
  if (
    emotions.some(
      (item) => item.id !== id && item.name.toLowerCase() === name.toLowerCase()
    )
  ) {
    showToast("Эмоция с таким названием уже есть", true);
    buildEmotionCards();
    return;
  }
  emo.name = name;
  config.character.emotions = emotions;
  buildEmotionCards();
  await saveConfig(true);
  showToast(`Эмоция переименована в «${name}»`);
}

function renderSizePreview() {
  const size = clamp(Number(UI.sizeSlider.value) || 160, 80, 350);
  UI.sizeValue.textContent = `${size} px`;
  UI.sizePreviewHost.innerHTML = "";
  const data = images[activeEmotion]?.processed;
  if (data) {
    const img = document.createElement("img");
    img.src = data;
    img.alt = activeEmotion;
    img.style.width = `${size}px`;
    img.style.height = `${size}px`;
    img.style.objectFit = "contain";
    UI.sizePreviewHost.appendChild(img);
  } else {
    const wrapper = document.createElement("div");
    wrapper.innerHTML = mascotSVG(activeEmotion);
    const svg = wrapper.firstElementChild;
    svg.setAttribute("width", String(size));
    svg.setAttribute("height", String(size));
    UI.sizePreviewHost.appendChild(svg);
  }
}

// ---------------------------------------------------------------------------
// Обработка фона на canvas
// ---------------------------------------------------------------------------

function getBgSettings() {
  return {
    mode: UI.bgMode.value,
    key_color: UI.bgColor.value.toUpperCase(),
    tolerance: clamp(Number(UI.bgTolerance.value) || 24, 5, 100),
    edge_band: clamp(Number(UI.bgBand.value) || 0, 0, 100),
  };
}

function hexToRgb(hex) {
  const clean = String(hex).replace("#", "").trim();
  const value = clean.length === 3
    ? clean.split("").map((ch) => ch + ch).join("")
    : clean.padEnd(6, "0").slice(0, 6);
  return [
    parseInt(value.slice(0, 2), 16) || 0,
    parseInt(value.slice(2, 4), 16) || 0,
    parseInt(value.slice(4, 6), 16) || 0,
  ];
}

const TRANSPARENT_ALPHA = 8;
const MIN_PERIMETER_TRANSPARENT_RATIO = 0.01;

/** Проверяет прозрачность по периметру изображения (готовый альфа-фон). */
export function hasTransparentPerimeter(imageData) {
  const { data, width, height } = imageData;
  if (width < 2 || height < 2) return false;
  const total = 2 * width + 2 * (height - 2);
  let transparent = 0;
  for (let x = 0; x < width; x += 1) {
    if (data[(x * 4) + 3] <= TRANSPARENT_ALPHA) transparent += 1;
    if (data[(((height - 1) * width) + x) * 4 + 3] <= TRANSPARENT_ALPHA) transparent += 1;
  }
  for (let y = 1; y < height - 1; y += 1) {
    if (data[((y * width) + 0) * 4 + 3] <= TRANSPARENT_ALPHA) transparent += 1;
    if (data[((y * width) + width - 1) * 4 + 3] <= TRANSPARENT_ALPHA) transparent += 1;
  }
  if (transparent <= 0) return false;
  return transparent >= total * MIN_PERIMETER_TRANSPARENT_RATIO;
}

/**
 * Scanline Flood Fill от периметра. Заполняет только внешнюю рамку шириной
 * bandPx и останавливается на контуре персонажа. Уже прозрачные пиксели
 * не участвуют в заливке.
 */
export function floodFillFromEdges(data, width, height, keyRgb, maxDistSq, bandPx) {
  if (bandPx <= 0) return 0;
  const visited = new Uint8Array(width * height);
  const stack = [];
  for (let x = 0; x < width; x += 1) {
    stack.push(x, 0);
    stack.push(x, height - 1);
  }
  for (let y = 0; y < height; y += 1) {
    stack.push(0, y);
    stack.push(width - 1, y);
  }

  const rightLimit = width - bandPx;
  const bottomLimit = height - bandPx;
  const inBand = (x, y) =>
    x < bandPx || x >= rightLimit || y < bandPx || y >= bottomLimit;

  const matches = (x, y) => {
    const index = (y * width + x) * 4;
    if (data[index + 3] <= TRANSPARENT_ALPHA) return false;
    const dr = data[index] - keyRgb[0];
    const dg = data[index + 1] - keyRgb[1];
    const db = data[index + 2] - keyRgb[2];
    return dr * dr + dg * dg + db * db <= maxDistSq;
  };

  let removed = 0;
  while (stack.length) {
    const y = stack.pop();
    const x = stack.pop();
    const base = y * width;
    if (visited[base + x] || !inBand(x, y) || !matches(x, y)) continue;

    let left = x;
    while (left > 0) {
      const nx = left - 1;
      if (visited[base + nx] || !inBand(nx, y) || !matches(nx, y)) break;
      left = nx;
    }
    let right = x;
    while (right < width - 1) {
      const nx = right + 1;
      if (visited[base + nx] || !inBand(nx, y) || !matches(nx, y)) break;
      right = nx;
    }

    for (let xi = left; xi <= right; xi += 1) {
      visited[base + xi] = 1;
      data[(base + xi) * 4 + 3] = 0;
    }
    removed += right - left + 1;

    for (const ny of [y - 1, y + 1]) {
      if (ny < 0 || ny >= height) continue;
      const nextBase = ny * width;
      let xi = left;
      while (xi <= right) {
        if (!visited[nextBase + xi] && inBand(xi, ny) && matches(xi, ny)) {
          stack.push(xi, ny);
          while (
            xi <= right &&
            !visited[nextBase + xi] &&
            inBand(xi, ny) &&
            matches(xi, ny)
          ) {
            xi += 1;
          }
        } else {
          xi += 1;
        }
      }
    }
  }
  return removed;
}

/**
 * Обрабатывает растровое изображение.
 * @returns {{canvas: HTMLCanvasElement, changed: boolean, original: ImageData|null, width: number, height: number}}
 */
function processRaster(img, maxSide) {
  const naturalWidth = img.naturalWidth || img.width;
  const naturalHeight = img.naturalHeight || img.height;
  const scale = Math.min(1, maxSide / Math.max(naturalWidth, naturalHeight));
  const width = Math.max(1, Math.round(naturalWidth * scale));
  const height = Math.max(1, Math.round(naturalHeight * scale));

  const canvas = document.createElement("canvas");
  canvas.width = width;
  canvas.height = height;
  const ctx = canvas.getContext("2d", { willReadFrequently: true });
  ctx.imageSmoothingEnabled = true;
  ctx.imageSmoothingQuality = "high";
  ctx.drawImage(img, 0, 0, width, height);

  const settings = getBgSettings();
  if (settings.mode === "none") {
    return { canvas, changed: false, original: null, width, height };
  }

  const imageData = ctx.getImageData(0, 0, width, height);
  const original = new ImageData(new Uint8ClampedArray(imageData.data), width, height);

  if (settings.mode === "auto" && hasTransparentPerimeter(imageData)) {
    return { canvas, changed: false, original, width, height };
  }

  const tolerance = clamp(Number(settings.tolerance) || 24, 5, 100);
  const maxDistSq = (tolerance * 2.55) ** 2;
  const bandPx = Math.round(Math.min(width, height) * (settings.edge_band / 100));
  const keyRgb = hexToRgb(settings.key_color);
  const removed = floodFillFromEdges(
    imageData.data,
    width,
    height,
    keyRgb,
    maxDistSq,
    bandPx
  );

  if (removed > 0) {
    ctx.putImageData(imageData, 0, 0);
  }
  return { canvas, changed: removed > 0, original, width, height };
}

function fitRect(imageWidth, imageHeight, canvasWidth, canvasHeight, padding = 8) {
  const scale = Math.min(
    (canvasWidth - padding * 2) / imageWidth,
    (canvasHeight - padding * 2) / imageHeight
  );
  const width = imageWidth * scale;
  const height = imageHeight * scale;
  return {
    x: (canvasWidth - width) / 2,
    y: (canvasHeight - height) / 2,
    width,
    height,
  };
}

async function renderBackgroundPreview() {
  const info = images[activeEmotion];
  UI.bgCanvas.hidden = true;
  UI.bgImage.hidden = true;
  UI.bgMascot.hidden = true;
  UI.bgImage.removeAttribute("src");
  previewState = null;

  UI.applyBgBtn.disabled = true;
  UI.pipetteBtn.disabled = true;

  if (!info || !info.original) {
    UI.bgMascot.innerHTML = mascotSVG(activeEmotion);
    UI.bgMascot.hidden = false;
    UI.bgPreviewHint.textContent =
      "Для этой эмоции используется встроенный SVG-маскот. Загрузите PNG, чтобы настроить удаление фона.";
    return;
  }

  if (isVectorOrAnimated(info.ext)) {
    UI.bgImage.src = info.original;
    UI.bgImage.hidden = false;
    UI.bgPreviewHint.textContent =
      "GIF и SVG сохраняются как есть: анимация и вектор не перерисовываются через canvas.";
    UI.pipetteBtn.disabled = true;
    return;
  }

  const img = await loadImage(info.original);
  const result = processRaster(img, 640);

  const canvas = UI.bgCanvas;
  const ctx = canvas.getContext("2d");
  ctx.clearRect(0, 0, canvas.width, canvas.height);
  const rect = fitRect(result.width, result.height, canvas.width, canvas.height);
  ctx.imageSmoothingEnabled = true;
  ctx.imageSmoothingQuality = "high";
  ctx.drawImage(result.canvas, rect.x, rect.y, rect.width, rect.height);

  const settings = getBgSettings();
  if (settings.mode !== "none" && settings.edge_band > 0) {
    const bandPx = Math.round(Math.min(rect.width, rect.height) * (settings.edge_band / 100));
    ctx.save();
    ctx.setLineDash([5, 4]);
    ctx.strokeStyle = "rgba(45, 212, 191, 0.9)";
    ctx.lineWidth = 1.4;
    ctx.strokeRect(
      rect.x + bandPx,
      rect.y + bandPx,
      Math.max(0, rect.width - bandPx * 2),
      Math.max(0, rect.height - bandPx * 2)
    );
    ctx.restore();
  }

  canvas.hidden = false;
  previewState = {
    img,
    originalPixels: result.original,
    width: result.width,
    height: result.height,
    rect,
  };
  UI.applyBgBtn.disabled = false;
  UI.pipetteBtn.disabled = false;
  UI.bgPreviewHint.textContent =
    settings.mode === "none"
      ? "Режим «Не удалять фон»: изображение не изменяется."
      : "Пунктирная рамка показывает границу зоны, в которой разрешена заливка.";
}

async function applyBackgroundToActiveImage() {
  const info = images[activeEmotion];
  if (!info?.original || isVectorOrAnimated(info.ext)) return;
  UI.applyBgBtn.disabled = true;
  try {
    const img = await loadImage(info.original);
    const result = processRaster(img, 1600);
    const finalUrl = result.changed ? result.canvas.toDataURL("image/png") : info.original;
    await invoke("save_emotion_image", { emotion: activeEmotion, dataUrl: finalUrl });
    const processed = await invoke("get_emotion_image", { emotion: activeEmotion });
    images[activeEmotion].processed = processed || finalUrl;
    images[activeEmotion].ext = extFromDataUrl(images[activeEmotion].processed);
    updateEmotionCard(activeEmotion);
    renderSizePreview();
    await renderBackgroundPreview();
    await emitTo("overlay", "config-changed");
    showToast(
      result.changed
        ? `Фон для «${emotionName(activeEmotion)}» удалён`
        : "Фон не изменён (прозрачный PNG или режим без удаления)"
    );
  } catch (error) {
    showToast(`Не удалось обработать изображение: ${error}`, true);
  } finally {
    UI.applyBgBtn.disabled = false;
  }
}

// ---------------------------------------------------------------------------
// Загрузка и сброс картинок
// ---------------------------------------------------------------------------

async function uploadImage(emotion) {
  try {
    const selected = await open({
      multiple: false,
      directory: false,
      title: `Выберите изображение для «${emotionName(emotion)}»`,
      filters: [
        {
          name: "Изображения",
          extensions: ["png", "gif", "svg", "webp", "jpg", "jpeg"],
        },
      ],
    });
    if (typeof selected !== "string") return;

    const dataUrl = await invoke("read_image_file", { path: selected });
    if (!dataUrl || typeof dataUrl !== "string") {
      showToast("Не удалось прочитать файл", true);
      return;
    }

    const ext = extFromDataUrl(dataUrl);
    await invoke("save_original_image", { emotion, dataUrl });

    let finalUrl = dataUrl;
    if (!isVectorOrAnimated(ext)) {
      const img = await loadImage(dataUrl);
      const result = processRaster(img, 1600);
      if (result.changed) finalUrl = result.canvas.toDataURL("image/png");
    }

    await invoke("save_emotion_image", { emotion, dataUrl: finalUrl });
    const processed = await invoke("get_emotion_image", { emotion });
    const original = await invoke("get_original_image", { emotion });
    images[emotion] = {
      processed: processed || finalUrl,
      original: original || dataUrl,
      ext: extFromDataUrl(processed || finalUrl),
    };
    updateEmotionCard(emotion);
    selectEmotion(emotion);
    await emitTo("overlay", "config-changed");
    showToast(`Изображение «${emotionName(emotion)}» сохранено`);
  } catch (error) {
    showToast(`Ошибка загрузки: ${error}`, true);
  }
}

async function resetImage(emotion) {
  try {
    await invoke("clear_emotion_image", { emotion });
    images[emotion] = { processed: null, original: null, ext: "" };
    updateEmotionCard(emotion);
    if (activeEmotion === emotion) {
      renderSizePreview();
      await renderBackgroundPreview();
    }
    await emitTo("overlay", "config-changed");
    showToast(`Изображение «${emotionName(emotion)}» сброшено`);
  } catch (error) {
    showToast(`Ошибка сброса: ${error}`, true);
  }
}

// ---------------------------------------------------------------------------
// Модели и сохранение настроек
// ---------------------------------------------------------------------------

function renderModelSelect() {
  const models = config?.api?.saved_models?.length
    ? config.api.saved_models
    : ["gpt-4o-mini"];
  const current = config?.api?.model || models[0];
  UI.modelSelect.innerHTML = models
    .map(
      (model) =>
        `<option value="${escapeHtml(model)}"${model === current ? " selected" : ""}>${escapeHtml(
          model
        )}</option>`
    )
    .join("");
  UI.removeModelBtn.disabled = models.length <= 1;
}

function addModel() {
  const value = UI.newModel.value.trim();
  if (!value) return;
  const models = config.api.saved_models || [];
  if (!models.includes(value)) models.push(value);
  config.api.saved_models = models;
  config.api.model = value;
  renderModelSelect();
  UI.newModel.value = "";
  saveConfig(true);
}

function removeModel() {
  const models = config.api.saved_models || [];
  if (models.length <= 1) return;
  const current = UI.modelSelect.value;
  config.api.saved_models = models.filter((model) => model !== current);
  config.api.model = config.api.saved_models[0];
  renderModelSelect();
  saveConfig(true);
}

function collectConfig() {
  const next = structuredClone(config);
  next.api.base_url = UI.baseUrl.value.trim() || "https://api.openai.com/v1";
  next.api.model = UI.modelSelect.value || next.api.model;
  next.api.saved_models = Array.from(
    new Set((next.api.saved_models || []).map((m) => String(m).trim()).filter(Boolean))
  );
  if (!next.api.saved_models.includes(next.api.model)) {
    next.api.saved_models.unshift(next.api.model);
  }
  next.api.context_limit = clamp(Number(UI.contextLimit.value) || 16, 2, 64);
  next.api.input_price_per_1m = Math.max(0, Number(UI.inPrice.value) || 0);
  next.api.output_price_per_1m = Math.max(0, Number(UI.outPrice.value) || 0);

  next.character.size = clamp(Number(UI.sizeSlider.value) || 160, 80, 350);
  next.character.background = getBgSettings();
  next.character.emotions = emotions.map((item) => ({ ...item }));

  next.persona.system_prompt = UI.systemPrompt.value;
  next.persona.grumpy_mode = UI.grumpyMode.checked;

  next.privacy.clipboard_enabled = UI.clipboardToggle.checked;

  return next;
}

async function saveConfig(silent = true) {
  if (!config) return;
  config = collectConfig();
  try {
    await invoke("save_config", { config });
    await emitTo("overlay", "config-changed");
    if (!silent) showToast("Настройки сохранены");
  } catch (error) {
    showToast(`Ошибка сохранения: ${error}`, true);
  }
}

const autoSave = debounce(() => saveConfig(true), 450);

const autoSaveBackground = debounce(async () => {
  await saveConfig(true);
  await renderBackgroundPreview();
}, 220);

// ---------------------------------------------------------------------------
// Приватность и системные действия
// ---------------------------------------------------------------------------

async function setClipboardEnabled(enabled) {
  UI.clipboardToggle.checked = enabled;
  UI.privacyState.textContent = enabled ? "включено" : "выключено";
  config.privacy.clipboard_enabled = enabled;
  await saveConfig(true);
  try {
    await invoke("set_clipboard_monitoring", { enabled });
  } catch (error) {
    showToast(`Не удалось переключить мониторинг: ${error}`, true);
  }
}

function onClipboardToggle() {
  const enabled = UI.clipboardToggle.checked;
  if (enabled && !config.privacy.clipboard_consent_acknowledged) {
    UI.clipboardToggle.checked = false;
    UI.privacyModal.classList.remove("hidden");
    return;
  }
  setClipboardEnabled(enabled);
}

async function confirmPrivacy() {
  config.privacy.clipboard_consent_acknowledged = true;
  UI.privacyModal.classList.add("hidden");
  await setClipboardEnabled(true);
}

function updateSession(session) {
  UI.sessionIn.textContent = formatTokens(session.inputTokens ?? session.input_tokens ?? 0);
  UI.sessionOut.textContent = formatTokens(session.outputTokens ?? session.output_tokens ?? 0);
  UI.sessionCost.textContent = formatCost(session.cost ?? 0);
}

function escapeHtml(value) {
  return String(value)
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");
}

// ---------------------------------------------------------------------------
// События интерфейса
// ---------------------------------------------------------------------------

function bindEvents() {
  UI.startPetBtn.addEventListener("click", async () => {
    await saveConfig(true);
    try {
      await invoke("launch_pet");
    } catch (error) {
      showToast(`Не удалось запустить персонажа: ${error}`, true);
    }
  });

  UI.saveBtn.addEventListener("click", () => saveConfig(false));

  UI.exitBtn.addEventListener("click", async () => {
    await saveConfig(true);
    invoke("quit_app");
  });

  UI.sizeSlider.addEventListener("input", () => {
    renderSizePreview();
    autoSave();
  });

  UI.addEmotionBtn.addEventListener("click", addEmotion);
  UI.newEmotionName.addEventListener("keydown", (event) => {
    if (event.key === "Enter") {
      event.preventDefault();
      addEmotion();
    }
  });

  UI.baseUrl.addEventListener("input", autoSave);
  UI.contextLimit.addEventListener("input", autoSave);
  UI.inPrice.addEventListener("input", autoSave);
  UI.outPrice.addEventListener("input", autoSave);
  UI.systemPrompt.addEventListener("input", autoSave);
  UI.grumpyMode.addEventListener("change", autoSave);

  UI.modelSelect.addEventListener("change", () => {
    config.api.model = UI.modelSelect.value;
    autoSave();
  });
  UI.addModelBtn.addEventListener("click", addModel);
  UI.newModel.addEventListener("keydown", (event) => {
    if (event.key === "Enter") {
      event.preventDefault();
      addModel();
    }
  });
  UI.removeModelBtn.addEventListener("click", removeModel);

  UI.apiKey.addEventListener("input", () => {
    const value = UI.apiKey.value.trim();
    if (!value) {
      config.api.api_key = "";
      literalApiKey = "";
      invoke("set_session_api_key", { key: "" }).catch(() => {});
    } else if (value.toLowerCase().startsWith("env:")) {
      config.api.api_key = value;
      literalApiKey = "";
      invoke("set_session_api_key", { key: "" }).catch(() => {});
    } else {
      // Литеральный ключ живёт только в памяти Rust-процесса и в config.json не попадает.
      config.api.api_key = "";
      literalApiKey = value;
      invoke("set_session_api_key", { key: value }).catch(() => {});
    }
    updateKeyHint();
    autoSave();
  });

  UI.toggleKey.addEventListener("click", () => {
    const isPassword = UI.apiKey.type === "password";
    UI.apiKey.type = isPassword ? "text" : "password";
    UI.toggleKey.textContent = isPassword ? "Скрыть" : "Показать";
  });

  UI.bgMode.addEventListener("change", () => {
    autoSaveBackground();
  });
  UI.bgColor.addEventListener("input", () => {
    UI.bgColorHex.textContent = UI.bgColor.value.toUpperCase();
    autoSaveBackground();
  });
  UI.bgTolerance.addEventListener("input", () => {
    UI.bgToleranceValue.textContent = UI.bgTolerance.value;
    autoSaveBackground();
  });
  UI.bgBand.addEventListener("input", () => {
    UI.bgBandValue.textContent = UI.bgBand.value;
    autoSaveBackground();
  });

  UI.pipetteBtn.addEventListener("click", () => {
    pipetteActive = !pipetteActive;
    UI.pipetteBtn.textContent = `Пипетка: ${pipetteActive ? "вкл" : "выкл"}`;
    UI.bgPreviewHost.classList.toggle("pipette", pipetteActive);
  });

  UI.bgCanvas.addEventListener("click", (event) => {
    if (!pipetteActive || !previewState?.originalPixels) return;
    const canvas = UI.bgCanvas;
    const bounds = canvas.getBoundingClientRect();
    const px = ((event.clientX - bounds.left) / bounds.width) * canvas.width;
    const py = ((event.clientY - bounds.top) / bounds.height) * canvas.height;
    const { rect, width, height, originalPixels } = previewState;
    if (
      px < rect.x ||
      py < rect.y ||
      px > rect.x + rect.width ||
      py > rect.y + rect.height
    ) {
      return;
    }
    const sx = clamp(
      Math.floor(((px - rect.x) / rect.width) * width),
      0,
      width - 1
    );
    const sy = clamp(
      Math.floor(((py - rect.y) / rect.height) * height),
      0,
      height - 1
    );
    const index = (sy * width + sx) * 4;
    if (originalPixels.data[index + 3] <= TRANSPARENT_ALPHA) {
      showToast("Пиксель прозрачный — выберите цвет фона", true);
      return;
    }
    const hex = `#${[0, 1, 2]
      .map((offset) => originalPixels.data[index + offset].toString(16).padStart(2, "0"))
      .join("")}`.toUpperCase();
    UI.bgColor.value = hex.toLowerCase();
    UI.bgColorHex.textContent = hex;
    UI.bgMode.value = "manual";
    pipetteActive = false;
    UI.pipetteBtn.textContent = "Пипетка: выкл";
    UI.bgPreviewHost.classList.remove("pipette");
    autoSaveBackground();
  });

  UI.applyBgBtn.addEventListener("click", applyBackgroundToActiveImage);

  UI.clipboardToggle.addEventListener("change", onClipboardToggle);
  UI.privacyConfirm.addEventListener("click", confirmPrivacy);
  UI.privacyCancel.addEventListener("click", () => {
    UI.clipboardToggle.checked = false;
    UI.privacyModal.classList.add("hidden");
  });

  UI.sessionReset.addEventListener("click", async () => {
    try {
      const session = await invoke("reset_session_usage");
      updateSession(session);
      emitTo("chat", "usage-updated", session).catch(() => {});
      showToast("Статистика сессии сброшена");
    } catch (error) {
      showToast(`Ошибка сброса статистики: ${error}`, true);
    }
  });
}

init();
