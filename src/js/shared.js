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

export function getInstanceContext() {
  const params = new URLSearchParams(window.location.search || "");
  const raw = params.get("instance") || params.get("agent") || "";
  const clean = raw.trim().toLowerCase().replace(/[^a-z0-9_-]/g, "").slice(0, 64);
  const instanceId = clean || "main";
  return { instanceId, agentId: instanceId, overlayLabel: `ov-${instanceId}`, chatLabel: `chat-${instanceId}` };
}

export function getAgent(config, agentId) {
  const agents = Array.isArray(config?.agents) ? config.agents : [];
  if (!agents.length) return null;
  return agents.find((a) => a.id === agentId) || agents.find((a) => a.id === "main") || agents[0];
}

export function agentEmotions(config, agentId) {
  return normalizeEmotions(getAgent(config, agentId)?.emotions ?? config?.character?.emotions);
}

export function agentName(config, agentId) {
  return getAgent(config, agentId)?.name || "Glebus";
}

export const APPEARANCE_PRESETS = {
  matte: { label: "Матовый (логотип)", accent: "#8A6BB0", bg: "#141018", panel: "#211A2B", chat_bg: "#211A2B", chat_user: "#5A4377", chat_assistant: "#241B30", text: "#EAE4F1" },
  ocean: { label: "Океан", accent: "#3E9BC4", bg: "#0B1622", panel: "#122334", chat_bg: "#10202F", chat_user: "#1F6F8B", chat_assistant: "#16293B", text: "#E3F0F7" },
  sunset: { label: "Закат", accent: "#D98A68", bg: "#1D1216", panel: "#2A1A20", chat_bg: "#261820", chat_user: "#8A4A3C", chat_assistant: "#301E26", text: "#F5E6DC" },
  forest: { label: "Лес", accent: "#6FA287", bg: "#101711", panel: "#1B2A20", chat_bg: "#18251C", chat_user: "#35604C", chat_assistant: "#1E3024", text: "#E2EFE4" },
  graphite: { label: "Графит", accent: "#9AA3B2", bg: "#121317", panel: "#1E2126", chat_bg: "#1B1E24", chat_user: "#4A5261", chat_assistant: "#23272F", text: "#ECEEF1" },
};

export function normalizeAppearance(raw) {
  const src = raw && typeof raw === "object" ? raw : {};
  const presetKey = APPEARANCE_PRESETS[src.preset] ? src.preset : "matte";
  const base = { ...APPEARANCE_PRESETS[presetKey] };
  const color = (v, fb) => (/^#[0-9a-f]{6}$/i.test(String(v || "")) ? String(v).toUpperCase() : fb);
  const side = (v) => ["top", "bottom", "left", "right"].includes(v) ? v : "top";
  return {
    preset: src.preset && APPEARANCE_PRESETS[src.preset] ? src.preset : (src.accent ? "custom" : presetKey),
    accent: color(src.accent, base.accent),
    bg: color(src.bg, base.bg),
    panel: color(src.panel, base.panel),
    chat_bg: color(src.chat_bg, base.chat_bg),
    chat_user: color(src.chat_user, base.chat_user),
    chat_assistant: color(src.chat_assistant, base.chat_assistant),
    text: color(src.text, base.text),
    chat_pos: side(src.chat_pos),
    thought_pos: side(src.thought_pos),
    chat_width: clamp(Number(src.chat_width) || 404, 320, 640),
    chat_height: clamp(Number(src.chat_height) || 516, 380, 760),
    font_size: clamp(Number(src.font_size) || 14, 12, 18),
    radius: clamp(Number(src.radius) || 16, 4, 28),
  };
}

export function applyAppearance(appearance) {
  const a = normalizeAppearance(appearance);
  const root = document.documentElement;
  root.style.setProperty("--bg", a.bg);
  root.style.setProperty("--panel", a.panel);
  root.style.setProperty("--accent", a.accent);
  root.style.setProperty("--accent-2", a.accent);
  root.style.setProperty("--accent-3", a.accent);
  root.style.setProperty("--text", a.text);
  root.style.setProperty("--chat-bg", a.chat_bg);
  root.style.setProperty("--chat-user", a.chat_user);
  root.style.setProperty("--chat-assistant", a.chat_assistant);
  root.style.setProperty("--radius", `${a.radius}px`);
  root.style.setProperty("--app-font-size", `${a.font_size}px`);
  document.body.style.fontSize = `${a.font_size}px`;
  return a;
}

/**
 * Хитбокс персонажа: bbox видимых (непрозрачных) пикселей картинки в долях 0..1
 * от её ширины/высоты. null = авто (overlay меряет сам по альфе при загрузке).
 * Пользовательская обрезка в хабе хранится в background.crop[emotion] или
 * в background.crop_all (применяется ко всем эмоциям агента).
 */
export function normalizeHitbox(raw) {
  if (!raw || typeof raw !== "object") return null;
  const num = (v, fb) => {
    const n = Number(v);
    return Number.isFinite(n) ? clamp(n, 0, 1) : fb;
  };
  const left = num(raw.left, 0);
  const top = num(raw.top, 0);
  const right = num(raw.right, 1);
  const bottom = num(raw.bottom, 1);
  if (right - left < 0.02 || bottom - top < 0.02) return null;
  return { left, top, right, bottom };
}

export function getAgentBackground(config, agentId) {
  const agent = getAgent(config, agentId);
  return agent?.background && typeof agent.background === "object"
    ? agent.background
    : (config?.character?.background && typeof config.character.background === "object" ? config.character.background : {});
}

/** Хитбокс для конкретной эмоции: личный crop → crop_all → авто(null). Всегда возвращает нормализованный bbox. */
export function getEmotionHitbox(config, agentId, emotion) {
  const bg = getAgentBackground(config, agentId);
  const perEmotion = bg?.crop && typeof bg.crop === "object" ? bg.crop[emotion] : null;
  return normalizeHitbox(perEmotion) || normalizeHitbox(bg?.crop_all) || null;
}

export function formatDateTime(ts) {
  const n = Number(ts) || 0;
  if (!n) return "—";
  try { return new Date(n).toLocaleString("ru-RU"); } catch { return "—"; }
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
