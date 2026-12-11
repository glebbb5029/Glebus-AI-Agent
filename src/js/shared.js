import { mascotSVG } from "./mascot.js";

export { mascotSVG };

export const DEFAULT_EMOTIONS = [
  { id: "idle", name: "Обычный" },
  { id: "thinking", name: "Думает" },
  { id: "happy", name: "Радуется" },
  { id: "angry", name: "Злится" },
];

export const EMOTIONS = DEFAULT_EMOTIONS.map((item) => item.id);
export const EMOTION_LABELS = Object.fromEntries(
  DEFAULT_EMOTIONS.map((item) => [item.id, item.name])
);
export const EMOTION_SHORT = Object.fromEntries(
  DEFAULT_EMOTIONS.map((item) => [item.id, item.id])
);

/**
 * Приводит список эмоций из конфига к безопасному виду:
 * [{id, name}], уникальные id, всегда есть idle.
 */
export function normalizeEmotions(raw) {
  const list = Array.isArray(raw) ? raw : [];
  const out = [];
  const ids = new Set();
  for (const item of list) {
    const id = String(item?.id ?? "").trim().toLowerCase();
    if (!/^[a-z0-9_-]{1,64}$/.test(id) || ids.has(id)) continue;
    const name =
      String(item?.name ?? id)
        .replace(/[\[\]]/g, " ")
        .replace(/\s+/g, " ")
        .trim()
        .slice(0, 32) || "Эмоция";
    ids.add(id);
    out.push({ id, name });
  }
  if (!out.length) return DEFAULT_EMOTIONS.map((item) => ({ ...item }));
  if (!ids.has("idle")) out.unshift({ id: "idle", name: "Обычный" });
  return out;
}

const FALLBACK_TAG_RE =
  /^\s*\*{0,2}\[\s*(IDLE|HAPPY|ANGRY|THINKING)\s*\]\*{0,2}\s*/i;

function escapeRegExp(value) {
  return String(value).replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function buildEmotionTagRegex(emotions) {
  const parts = [];
  for (const emotion of emotions) {
    if (emotion.name) parts.push(escapeRegExp(emotion.name.trim()));
    if (emotion.id) parts.push(escapeRegExp(emotion.id.trim()));
  }
  const unique = [...new Set(parts.filter(Boolean))].sort(
    (a, b) => b.length - a.length
  );
  if (!unique.length) return FALLBACK_TAG_RE;
  return new RegExp(
    `^\\s*\\*{0,2}\\[\\s*(${unique.join("|")})\\s*\\]\\*{0,2}\\s*`,
    "i"
  );
}

/**
 * Гарантированно вырезает ведущий тег эмоции (по её названию или id) из текста.
 * Поддерживает `[Название]`, `**[Название]**`, английские `[HAPPY]` и повторные теги.
 */
export function stripEmotionTag(raw, emotions = DEFAULT_EMOTIONS) {
  const list = normalizeEmotions(emotions);
  const regex = buildEmotionTagRegex(list);
  let text = typeof raw === "string" ? raw : "";
  let previous;
  do {
    previous = text;
    text = text.replace(regex, "").replace(FALLBACK_TAG_RE, "");
  } while (text !== previous);
  return text;
}

/**
 * Извлекает эмоцию из ведущего тега. Ищет совпадение по названию эмоции
 * (как выбирает нейросеть) или по её id.
 * @returns {{emotion: string, text: string}} emotion — id эмоции
 */
export function parseEmotionTag(raw, emotions = DEFAULT_EMOTIONS) {
  const source = typeof raw === "string" ? raw : "";
  const list = normalizeEmotions(emotions);
  const idleId = list.find((item) => item.id === "idle")?.id || list[0].id;
  if (!source) return { emotion: idleId, text: "" };

  const match = source.match(buildEmotionTagRegex(list));
  if (!match) return { emotion: idleId, text: source.trim() };

  const matched = match[1].trim().toLowerCase();
  const found = list.find(
    (item) =>
      item.name.trim().toLowerCase() === matched ||
      item.id.toLowerCase() === matched
  );
  return {
    emotion: found ? found.id : idleId,
    text: stripEmotionTag(source, list).replace(/^\s+/, ""),
  };
}

export function clamp(value, min, max) {
  return Math.min(max, Math.max(min, value));
}

export function debounce(fn, delay = 300) {
  let timer = null;
  const wrapped = (...args) => {
    clearTimeout(timer);
    timer = setTimeout(() => fn(...args), delay);
  };
  wrapped.cancel = () => clearTimeout(timer);
  return wrapped;
}

export function formatTokens(value) {
  const n = Number(value) || 0;
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(2)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}k`;
  return String(n);
}

export function formatCost(value) {
  const n = Number(value) || 0;
  if (n === 0) return "$0.0000";
  if (n < 0.0001) return "<$0.0001";
  return `$${n.toFixed(4)}`;
}

/**
 * Локальный фильтр безопасности для текста из буфера обмена.
 * Длинные строки без пробелов считаются секретами и игнорируются.
 */
export function isSafeClipboardText(text) {
  if (!text || typeof text !== "string") return false;
  const stripped = text.trim();
  if (stripped.length <= 15) return false;
  const hasWhitespace = /\s/.test(stripped);
  if (stripped.length > 20 && !hasWhitespace) return false;
  return true;
}

export function mimeToExt(mime) {
  const map = {
    "image/png": "png",
    "image/gif": "gif",
    "image/svg+xml": "svg",
    "image/webp": "webp",
    "image/jpeg": "jpg",
    "image/jpg": "jpg",
  };
  return map[mime] || "png";
}

export function extFromDataUrl(dataUrl) {
  const match = /^data:([^;,]+)/i.exec(dataUrl || "");
  return match ? mimeToExt(match[1].toLowerCase()) : "png";
}

export function isVectorOrAnimated(ext) {
  return ext === "gif" || ext === "svg";
}

export function loadImage(src) {
  return new Promise((resolve, reject) => {
    const img = new Image();
    img.onload = () => resolve(img);
    img.onerror = () => reject(new Error("Не удалось загрузить изображение"));
    img.src = src;
  });
}

export function showToast(message, isError = false) {
  const el = document.getElementById("toast");
  if (!el) return;
  el.textContent = message;
  el.classList.toggle("error", isError);
  el.hidden = false;
  clearTimeout(showToast._timer);
  showToast._timer = setTimeout(() => {
    el.hidden = true;
  }, 3200);
}
