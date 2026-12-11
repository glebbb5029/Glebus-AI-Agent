import { mascotSVG } from "./mascot.js";

export { mascotSVG };

export const EMOTIONS = ["idle", "thinking", "happy", "angry"];
export const EMOTION_LABELS = {
  idle: "Обычный",
  thinking: "Думает",
  happy: "Радуется",
  angry: "Злится",
};
export const EMOTION_SHORT = {
  idle: "idle",
  thinking: "thinking",
  happy: "happy",
  angry: "angry",
};

const EMOTION_TAG_RE =
  /^\s*["'«»“”„`*_]*\s*\[\s*(IDLE|HAPPY|ANGRY|THINKING)\s*\]\s*["'«»“”„`*_]*\s*[:\-–—]?\s*/i;

/**
 * Строгое правило интерфейса: ответ начинается с [IDLE]/[HAPPY]/[ANGRY]/[THINKING],
 * допускается обрамление звёздочками (**[HAPPY]**). Используется как
 * гарантированный «вырезатель» тега перед рендером Markdown.
 */
export const STRICT_EMOTION_TAG_RE = /^\s*\*?\[(IDLE|HAPPY|ANGRY|THINKING)\]\*?\s*/i;

/**
 * Гарантированно вырезает ведущий тег эмоции из текста ответа.
 * Основной проход — точное правило из ТЗ, запасной — допускает `**`, кавычки
 * и повторные теги. Не зависит от регистра.
 */
export function stripEmotionTag(raw) {
  let text = typeof raw === "string" ? raw : "";
  let previous;
  do {
    previous = text;
    text = text.replace(STRICT_EMOTION_TAG_RE, "").replace(EMOTION_TAG_RE, "");
  } while (text !== previous);
  return text;
}

/**
 * Извлекает тег эмоции из начала ответа.
 * Сначала пробует строгое правило, затем — расширенное (кавычки и т. п.).
 * @returns {{emotion: string, text: string}}
 */
export function parseEmotionTag(raw) {
  const source = typeof raw === "string" ? raw : "";
  if (!source) return { emotion: "idle", text: "" };

  const match = source.match(STRICT_EMOTION_TAG_RE) || source.match(EMOTION_TAG_RE);
  if (!match) return { emotion: "idle", text: source.trim() };
  return {
    emotion: match[1].toLowerCase(),
    text: stripEmotionTag(source).replace(/^\s+/, ""),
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
