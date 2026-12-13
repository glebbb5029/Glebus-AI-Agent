import { getVersion } from "@tauri-apps/api/app";
import { invoke } from "@tauri-apps/api/core";
import { emitTo, listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";

import {
  APPEARANCE_PRESETS,
  agentEmotions,
  applyAppearance,
  clamp,
  debounce,
  extFromDataUrl,
  formatCost,
  formatDateTime,
  formatTokens,
  getEmotionHitbox,
  isVectorOrAnimated,
  loadImage,
  mascotSVG,
  normalizeAppearance,
  normalizeEmotions,
  normalizeHitbox,
  showToast,
} from "./shared.js";
import { HIDE_SAVE_TABS, TAB_META } from "./tabs.js";
import { renderSupportCards } from "./support.js";
import {
  TOOLS,
  createAllowlistController,
  createToolPermissionRow,
  hasPartialPermissions,
  normalizeToolPermissions,
  renderSkeletonRows,
  saveToolPermission,
  toAllowlistEntry,
} from "./hubTools.js";

const $ = (id) => document.getElementById(id);

const UI = {
  sizeSlider: $("sizeSlider"),
  sizeValue: $("sizeValue"),
  sizePreviewHost: $("sizePreviewHost"),
  saveBtn: $("saveBtn"),
  tabTitle: $("tabTitle"),
  tabSubtitle: $("tabSubtitle"),
  agentsList: $("agentsList"),
  agentsCount: $("agentsCount"),
  addAgentBtn: $("addAgentBtn"),
  newAgentName: $("newAgentName"),
  launchAgentSelect: $("launchAgentSelect"),
  launchChatMode: $("launchChatMode"),
  launchAgentBtn: $("launchAgentBtn"),
  launchAllBtn: $("launchAllBtn"),
  runningList: $("runningList"),
  dialogsAgentFilter: $("dialogsAgentFilter"),
  refreshDialogsBtn: $("refreshDialogsBtn"),
  dialogsList: $("dialogsList"),
  dlgTotalChats: $("dlgTotalChats"),
  dlgTotalMessages: $("dlgTotalMessages"),
  dlgTotalTokens: $("dlgTotalTokens"),
  dlgTotalCost: $("dlgTotalCost"),
  editorAgentSelect: $("editorAgentSelect"),
  editorAgentName: $("editorAgentName"),
  renameAgentBtn: $("renameAgentBtn"),
  deleteAgentBtn: $("deleteAgentBtn"),
  appearancePreset: $("appearancePreset"),
  appearanceAccent: $("appearanceAccent"), appearanceAccentHex: $("appearanceAccentHex"),
  appearanceBg: $("appearanceBg"), appearanceBgHex: $("appearanceBgHex"),
  appearancePanel: $("appearancePanel"), appearancePanelHex: $("appearancePanelHex"),
  appearanceText: $("appearanceText"), appearanceTextHex: $("appearanceTextHex"),
  appearanceChatBg: $("appearanceChatBg"), appearanceChatBgHex: $("appearanceChatBgHex"),
  appearanceChatUser: $("appearanceChatUser"), appearanceChatUserHex: $("appearanceChatUserHex"),
  appearanceChatAssistant: $("appearanceChatAssistant"), appearanceChatAssistantHex: $("appearanceChatAssistantHex"),
  appearanceChatPos: $("appearanceChatPos"),
  appearanceThoughtPos: $("appearanceThoughtPos"),
  appearanceChatWidth: $("appearanceChatWidth"), appearanceChatWidthValue: $("appearanceChatWidthValue"),
  appearanceChatHeight: $("appearanceChatHeight"), appearanceChatHeightValue: $("appearanceChatHeightValue"),
  appearanceFontSize: $("appearanceFontSize"), appearanceFontSizeValue: $("appearanceFontSizeValue"),
  appearanceRadius: $("appearanceRadius"), appearanceRadiusValue: $("appearanceRadiusValue"),
  appearancePreview: $("appearancePreview"),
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
  hitboxState: $("hitboxState"),
  hitboxHint: $("hitboxHint"),
  hitboxApplyAll: $("hitboxApplyAll"),
  hitboxAutoBtn: $("hitboxAutoBtn"),
  hitboxResetBtn: $("hitboxResetBtn"),
  hitboxLeft: $("hitboxLeft"), hitboxLeftValue: $("hitboxLeftValue"),
  hitboxRight: $("hitboxRight"), hitboxRightValue: $("hitboxRightValue"),
  hitboxTop: $("hitboxTop"), hitboxTopValue: $("hitboxTopValue"),
  hitboxBottom: $("hitboxBottom"), hitboxBottomValue: $("hitboxBottomValue"),
  systemPrompt: $("systemPrompt"),
  grumpyMode: $("grumpyMode"),
  clipboardToggle: $("clipboardToggle"),
  privacyState: $("privacyState"),
  privacyModal: $("privacyModal"),
  privacyConfirm: $("privacyConfirm"),
  privacyCancel: $("privacyCancel"),
  supportWallets: $("supportWallets"),
  toolPermAgent: $("toolPermAgent"),
  toolPermRows: $("toolPermRows"),
  toolPermHint: $("toolPermHint"),
  allowlistRows: $("allowlistRows"),
  newAllowExe: $("newAllowExe"),
  newAllowArgs: $("newAllowArgs"),
  addAllowBtn: $("addAllowBtn"),
  allowlistError: $("allowlistError"),
};

let config = null;
/** Секретный ключ, введённый вручную: живёт только в памяти этой сессии. */
let literalApiKey = "";
let editingAgentId = "main";
let runningInstances = [];
let allChatsCache = [];
let emotions = normalizeEmotions(null);
let activeEmotion = emotions[0].id;
let pipetteActive = false;
let previewState = null;
// Drag ручек хитбокса на превью: {corner, pointerId} | null
let hitboxDrag = null;
/** Редактор белого списка команд; создаётся в renderAllowlistCard. */
let allowlistController = null;

/** @type {Record<string, {processed: string|null, original: string|null, ext: string}>} */
const images = {};

// ---------------------------------------------------------------------------
// Инициализация
// ---------------------------------------------------------------------------

function switchTab(tab) {
  document.querySelectorAll(".rail-btn[data-tab]").forEach((b) => b.classList.toggle("active", b.dataset.tab === tab));
  document.querySelectorAll(".tab-panel").forEach((p) => p.classList.toggle("active", p.dataset.panel === tab));
  UI.saveBtn.hidden = HIDE_SAVE_TABS.has(tab);
  const meta = TAB_META[tab] || TAB_META.agents;
  if (UI.tabTitle) UI.tabTitle.textContent = meta[0];
  if (UI.tabSubtitle) UI.tabSubtitle.textContent = meta[1];
  if (tab === "dialogs") loadDialogs().catch(() => {});
  if (tab === "agents" || tab === "launch") refreshRunning().catch(() => {});
}

async function refreshRunning() {
  // Короткие повторные попытки: окно могло только что создаться, реестр в Rust обновляется синхронно при запуске,
  // но list_instances в момент клика может ещё не видеть инстанс — поэтому ждём и переспрашиваем.
  for (let attempt = 0; attempt < 4; attempt++) {
    try {
      const ids = await invoke("list_instances");
      if (Array.isArray(ids)) runningInstances = ids;
    } catch { runningInstances = []; }
    renderAgentsList();
    renderRunningList();
    renderAgentSelects();
    if (attempt < 3) await new Promise((r) => setTimeout(r, 120 * (attempt + 1)));
  }
}

function agentById(id) {
  return (config?.agents || []).find((a) => a.id === id) || config?.agents?.[0] || null;
}

function isRunning(id) { return runningInstances.includes(id); }

async function init() {
  bindEvents();
  bindTabs();
  bindSettings();
  renderSupportCards(UI.supportWallets, { onCopy: copySupportAddress });
  renderSkeletonRows(UI.toolPermRows, 4, "tool-perm-row skeleton-row");
  renderSkeletonRows(UI.allowlistRows, 2, "allow-row skeleton-row");

  try {
    config = await invoke("load_config");
    editingAgentId = agentById(editingAgentId)?.id || "main";
    await bootstrapData();
  } catch (error) {
    showToast(`Не удалось загрузить настройки: ${error}`, true);
    // Карточки прав и белого списка показывают ошибку с действием восстановления.
    renderPermissionsCard();
    renderAllowlistCard();
  }

  if (config?.privacy?.clipboard_enabled) {
    invoke("set_clipboard_monitoring", { enabled: true }).catch(() => {});
  }

  await listen("usage-updated", (event) => updateSession(event.payload || {}));
  await listen("instances-changed", async () => { await refreshRunning(); });
  await listen("chats-changed", async () => { await loadDialogs(); });
}

/** Загружает данные конфигурации во все экраны хаба, включая права и белый список. */
async function bootstrapData() {
  applyConfigToUi(config);
  await loadAllImages();
  renderSizePreview();
  await renderBackgroundPreview();
  updateSession(config.session || {});
  await refreshRunning();
  await loadDialogs();
}

function applyConfigToUi(cfg) {
  const agent = agentById(editingAgentId);
  emotions = normalizeEmotions(agent?.emotions ?? cfg.character?.emotions);
  renderAgentSelects();
  renderAppearanceUi(normalizeAppearance(cfg.appearance));
  applyAppearance(cfg.appearance);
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

  const character = agent || cfg.character || {};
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

  UI.systemPrompt.value = agent?.system_prompt ?? cfg.persona?.system_prompt ?? "";
  UI.grumpyMode.checked = Boolean(agent?.grumpy_mode ?? cfg.persona?.grumpy_mode);
  if (UI.editorAgentName) UI.editorAgentName.value = agent?.name || "Glebus";

  UI.clipboardToggle.checked = Boolean(cfg.privacy?.clipboard_enabled);
  UI.privacyState.textContent = UI.clipboardToggle.checked ? "включено" : "выключено";

  renderPermissionsCard();
  renderAllowlistCard();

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
        processed = await invoke("get_emotion_image", { emotion, agentId: editingAgentId });
      } catch {
        processed = null;
      }
      try {
        original = await invoke("get_original_image", { emotion, agentId: editingAgentId });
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
  syncEditingAgentToConfig();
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
  syncEditingAgentToConfig();
  if (activeEmotion === id) activeEmotion = emotions[0].id;
  try {
    await invoke("clear_emotion_image", { emotion: id, agentId: editingAgentId });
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
  syncEditingAgentToConfig();
  buildEmotionCards();
  await saveConfig(true);
  showToast(`Эмоция переименована в «${name}»`);
}

function renderSizePreview() {
  const size = clamp(Number(UI.sizeSlider.value) || 160, 80, 350);
  UI.sizeValue.textContent = `${size} px`;
  const data = images[activeEmotion]?.processed;
  // При движении ползунка не пересоздаём и не декодируем один и тот же растр.
  const existing = UI.sizePreviewHost.firstElementChild;
  if (data && existing?.tagName === "IMG" && existing.getAttribute("src") === data) {
    existing.alt = activeEmotion;
    existing.style.width = existing.style.height = `${size}px`;
    return;
  }
  UI.sizePreviewHost.innerHTML = "";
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
  const prev = agentById(editingAgentId)?.background || config?.character?.background || {};
  return {
    mode: UI.bgMode.value,
    key_color: UI.bgColor.value.toUpperCase(),
    tolerance: clamp(Number(UI.bgTolerance.value) || 24, 5, 100),
    edge_band: clamp(Number(UI.bgBand.value) || 0, 0, 100),
    crop: prev.crop && typeof prev.crop === "object" ? structuredClone(prev.crop) : {},
    crop_all: prev.crop_all ? structuredClone(prev.crop_all) : null,
  };
}

/** Текущая обрезка хитбокса из ползунков: проценты среза с каждой стороны → доли 0..1. */
function hitboxFromSliders() {
  const left = clamp(Number(UI.hitboxLeft.value) || 0, 0, 90) / 100;
  const rightCut = clamp(Number(UI.hitboxRight.value) || 0, 0, 90) / 100;
  const top = clamp(Number(UI.hitboxTop.value) || 0, 0, 90) / 100;
  const bottomCut = clamp(Number(UI.hitboxBottom.value) || 0, 0, 90) / 100;
  return { left, top, right: 1 - rightCut, bottom: 1 - bottomCut };
}

function syncHitboxSliders(box) {
  const set = (el, valEl, v) => {
    const pct = Math.round(clamp(Number(v) || 0, 0, 0.9) * 100);
    if (el) el.value = pct;
    if (valEl) valEl.textContent = pct;
  };
  if (!box) {
    set(UI.hitboxLeft, UI.hitboxLeftValue, 0);
    set(UI.hitboxRight, UI.hitboxRightValue, 0);
    set(UI.hitboxTop, UI.hitboxTopValue, 0);
    set(UI.hitboxBottom, UI.hitboxBottomValue, 0);
    return;
  }
  set(UI.hitboxLeft, UI.hitboxLeftValue, box.left);
  set(UI.hitboxRight, UI.hitboxRightValue, 1 - box.right);
  set(UI.hitboxTop, UI.hitboxTopValue, box.top);
  set(UI.hitboxBottom, UI.hitboxBottomValue, 1 - box.bottom);
}

function boxToPctLabel(box) {
  if (!box) return "авто";
  const p = (v) => `${Math.round(v * 100)}%`;
  return `L${p(box.left)} T${p(box.top)} R${p(box.right)} B${p(box.bottom)}`;
}

/**
 * Записывает текущий хитбокс в background агента (crop[emotion] или crop_all),
 * обновляет UI и сохраняет конфиг (с событием config-changed в overlay).
 */
async function commitHitbox(box, { applyAll } = {}) {
  const agent = agentById(editingAgentId);
  if (!agent) return;
  if (!agent.background || typeof agent.background !== "object") agent.background = {};
  if (!agent.background.crop || typeof agent.background.crop !== "object") agent.background.crop = {};
  const normalized = normalizeHitbox(box);
  if (applyAll) {
    agent.background.crop_all = normalized;
  } else if (normalized) {
    agent.background.crop[activeEmotion] = normalized;
  } else {
    delete agent.background.crop[activeEmotion];
  }
  syncHitboxSliders(normalized);
  if (UI.hitboxState) UI.hitboxState.textContent = applyAll ? "для всех эмоций" : normalized ? "обрезан" : "авто";
  drawHitboxFrame();
  await saveConfig(true, { hitboxAgent: editingAgentId });
}

function currentStoredHitbox() {
  return getEmotionHitbox(config, editingAgentId, activeEmotion);
}

function updateHitboxUiFromStored() {
  const custom = currentStoredHitbox();
  const applyAll = Boolean(UI.hitboxApplyAll?.checked);
  const bg = agentById(editingAgentId)?.background || {};
  const isAll = Boolean(bg.crop_all);
  if (UI.hitboxApplyAll) UI.hitboxApplyAll.checked = isAll;
  syncHitboxSliders(custom);
  if (UI.hitboxState) UI.hitboxState.textContent = isAll ? "для всех эмоций" : custom ? "обрезан" : "авто";
  drawHitboxFrame();
}

function drawHitboxFrame(dragBox) {
  const hostEl = UI.bgPreviewHost;
  if (!hostEl || !previewState?.rect) return;
  // Удаляем старую рамку.
  hostEl.querySelectorAll(".hitbox-frame").forEach((el) => el.remove());
  const { rect } = previewState;
  const custom = dragBox ?? currentStoredHitbox();
  const box = custom || previewState.autoBox || { left: 0, top: 0, right: 1, bottom: 1 };
  const frame = document.createElement("div");
  frame.className = "hitbox-frame" + (custom ? "" : " auto");
  const x = rect.x + box.left * rect.width;
  const y = rect.y + box.top * rect.height;
  const w = Math.max(8, (box.right - box.left) * rect.width);
  const h = Math.max(8, (box.bottom - box.top) * rect.height);
  // rect задан в пикселях canvas; у скрытой вкладки размеры DOM равны нулю.
  const canvas = UI.bgCanvas;
  frame.style.left = `${(x / canvas.width) * 100}%`;
  frame.style.top = `${(y / canvas.height) * 100}%`;
  frame.style.width = `${(w / canvas.width) * 100}%`;
  frame.style.height = `${(h / canvas.height) * 100}%`;
  for (const corner of ["tl", "tr", "bl", "br"]) {
    const handle = document.createElement("div");
    handle.className = `hitbox-corner ${corner}`;
    handle.dataset.corner = corner;
    const pos = {
      tl: ["0%", "0%"], tr: ["100%", "0%"], bl: ["0%", "100%"], br: ["100%", "100%"],
    }[corner];
    handle.style.left = pos[0];
    handle.style.top = pos[1];
    handle.addEventListener("pointerdown", onHitboxCornerDown);
    frame.appendChild(handle);
  }
  hostEl.appendChild(frame);
}

function onHitboxCornerDown(event) {
  if (!previewState) return;
  event.preventDefault();
  event.stopPropagation();
  const corner = event.currentTarget.dataset.corner;
  hitboxDrag = { corner, pointerId: event.pointerId };
  try { event.currentTarget.setPointerCapture(event.pointerId); } catch {}
  UI.bgPreviewHost.classList.add("hitbox-drag");
}

function onHitboxPointerMove(event) {
  if (!hitboxDrag || !previewState?.rect) return;
  const canvas = UI.bgCanvas;
  const bounds = canvas.getBoundingClientRect();
  const px = ((event.clientX - bounds.left) / bounds.width) * canvas.width;
  const py = ((event.clientY - bounds.top) / bounds.height) * canvas.height;
  const { rect } = previewState;
  const fx = clamp((px - rect.x) / rect.width, 0, 1);
  const fy = clamp((py - rect.y) / rect.height, 0, 1);
  const cur = currentStoredHitbox() || previewState.autoBox || { left: 0, top: 0, right: 1, bottom: 1 };
  const box = { ...cur };
  switch (hitboxDrag.corner) {
    case "tl": box.left = fx; box.top = fy; break;
    case "tr": box.right = fx; box.top = fy; break;
    case "bl": box.left = fx; box.bottom = fy; break;
    case "br": box.right = fx; box.bottom = fy; break;
  }
  // Не даём рамке выродиться.
  const min = 0.04;
  if (box.right - box.left < min) { if (hitboxDrag.corner.includes("l")) box.left = box.right - min; else box.right = box.left + min; }
  if (box.bottom - box.top < min) { if (hitboxDrag.corner.includes("t")) box.top = box.bottom - min; else box.bottom = box.top + min; }
  box.left = clamp(box.left, 0, 1); box.top = clamp(box.top, 0, 1);
  box.right = clamp(box.right, 0, 1); box.bottom = clamp(box.bottom, 0, 1);
  syncHitboxSliders(box);
  // Временно рисуем без сохранения: подменяем stored на лету через previewState.dragBox.
  previewState.dragBox = box;
  drawHitboxFrame(box);
}

async function onHitboxPointerUp(event) {
  if (!hitboxDrag) return;
  const box = previewState?.dragBox;
  hitboxDrag = null;
  UI.bgPreviewHost?.classList.remove("hitbox-drag");
  if (box) {
    previewState.dragBox = null;
    await commitHitbox(box, { applyAll: Boolean(UI.hitboxApplyAll?.checked) });
    showToast(UI.hitboxApplyAll?.checked ? "Общий хитбокс сохранён" : `Хитбокс эмоции «${emotionName(activeEmotion)}» обрезан`);
  }
}

/** Автозамер bbox по альфе для ImageData (используется в превью и при «Авто»). */
function measureAlphaBox(imageData) {
  if (!imageData) return null;
  const { data, width, height } = imageData;
  let minX = width, maxX = -1, minY = height, maxY = -1;
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      if (data[(y * width + x) * 4 + 3] > TRANSPARENT_ALPHA) {
        if (x < minX) minX = x;
        if (x > maxX) maxX = x;
        if (y < minY) minY = y;
        if (y > maxY) maxY = y;
      }
    }
  }
  if (maxX < minX || maxY < minY) return null;
  return normalizeHitbox({
    left: minX / width,
    top: minY / height,
    right: (maxX + 1) / width,
    bottom: (maxY + 1) / height,
  });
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
 * bandPx и останавливается на контуре агента. Уже прозрачные пиксели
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
 * Обрезает canvas по bbox непрозрачных пикселей (+ небольшой паддинг под тень/касание).
 * Возвращает null, если обрезать нечего (полностью непрозрачная или пустая картинка).
 * Если передан original ImageData тех же размеров — возвращает и его обрезанную копию
 * (для пипетки в превью, чтобы координаты не разъезжались).
 */
function trimCanvasToAlpha(canvas, original) {
  const width = canvas.width;
  const height = canvas.height;
  if (width < 2 || height < 2) return null;
  const ctx = canvas.getContext("2d", { willReadFrequently: true });
  const data = ctx.getImageData(0, 0, width, height).data;
  let minX = width, maxX = -1, minY = height, maxY = -1;
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      if (data[(y * width + x) * 4 + 3] > TRANSPARENT_ALPHA) {
        if (x < minX) minX = x;
        if (x > maxX) maxX = x;
        if (y < minY) minY = y;
        if (y > maxY) maxY = y;
      }
    }
  }
  if (maxX < minX || maxY < minY) return null;
  const pad = Math.max(4, Math.round(Math.max(width, height) * 0.02));
  const left = Math.max(0, minX - pad);
  const top = Math.max(0, minY - pad);
  const right = Math.min(width, maxX + 1 + pad);
  const bottom = Math.min(height, maxY + 1 + pad);
  if (left === 0 && top === 0 && right === width && bottom === height) return null;

  const outW = right - left;
  const outH = bottom - top;
  const out = document.createElement("canvas");
  out.width = outW;
  out.height = outH;
  const octx = out.getContext("2d");
  octx.imageSmoothingEnabled = true;
  octx.imageSmoothingQuality = "high";
  octx.drawImage(canvas, left, top, outW, outH, 0, 0, outW, outH);

  let croppedOriginal = null;
  if (original && original.width === width && original.height === height) {
    croppedOriginal = new ImageData(outW, outH);
    const src = original.data;
    const dst = croppedOriginal.data;
    for (let row = 0; row < outH; row++) {
      const srcOff = ((top + row) * width + left) * 4;
      dst.set(src.subarray(srcOff, srcOff + outW * 4), row * outW * 4);
    }
  }
  return { canvas: out, width: outW, height: outH, original: croppedOriginal };
}

/**
 * Обрабатывает растровое изображение: удаление фона + обрезка прозрачных полей
 * точно до видимого персонажа (чтобы окно оверлея не перекрывало лишнюю область).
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
  let changed = false;
  let original = null;
  let workCanvas = canvas;

  if (settings.mode !== "none") {
    const imageData = ctx.getImageData(0, 0, width, height);
    original = new ImageData(new Uint8ClampedArray(imageData.data), width, height);

    const skipFlood = settings.mode === "auto" && hasTransparentPerimeter(imageData);
    if (!skipFlood) {
      const tolerance = clamp(Number(settings.tolerance) || 24, 5, 100);
      const maxDistSq = (tolerance * 2.55) ** 2;
      const bandPx = Math.round(Math.min(width, height) * (settings.edge_band / 100));
      const keyRgb = hexToRgb(settings.key_color);
      const removed = floodFillFromEdges(imageData.data, width, height, keyRgb, maxDistSq, bandPx);
      if (removed > 0) {
        ctx.putImageData(imageData, 0, 0);
        changed = true;
      }
    }
  }

  // Обрезка прозрачных полей до самого персонажа — в любом режиме фона.
  const trimmed = trimCanvasToAlpha(workCanvas, original);
  if (trimmed) {
    workCanvas = trimmed.canvas;
    changed = true;
    if (trimmed.original) original = trimmed.original;
  }

  return { canvas: workCanvas, changed, original, width: workCanvas.width, height: workCanvas.height };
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
  UI.bgPreviewHost.querySelectorAll(".hitbox-frame").forEach((el) => el.remove());

  UI.applyBgBtn.disabled = true;
  UI.pipetteBtn.disabled = true;
  updateHitboxUiFromStored();

  if (!info || !info.original) {
    UI.bgMascot.innerHTML = mascotSVG(activeEmotion);
    UI.bgMascot.hidden = false;
    UI.bgPreviewHint.textContent =
      "Для этой эмоции используется встроенный SVG-маскот. Загрузите PNG, чтобы настроить удаление фона.";
    if (UI.hitboxHint) UI.hitboxHint.textContent = "SVG-маскот: хитбокс считается автоматически, ручная обрезка недоступна.";
    return;
  }

  if (isVectorOrAnimated(info.ext)) {
    UI.bgImage.src = info.original;
    UI.bgImage.hidden = false;
    UI.bgPreviewHint.textContent =
      "GIF и SVG сохраняются как есть: анимация и вектор не перерисовываются через canvas.";
    UI.pipetteBtn.disabled = true;
    if (UI.hitboxHint) UI.hitboxHint.textContent = "Для GIF и SVG хитбокс определяется автоматически. Ручная обрезка недоступна.";
    return;
  }

  const img = await loadImage(info.original);
  const result = processRaster(img, 640);

  const canvas = UI.bgCanvas;
  const cctx = canvas.getContext("2d");
  cctx.clearRect(0, 0, canvas.width, canvas.height);
  const rect = fitRect(result.width, result.height, canvas.width, canvas.height);
  cctx.imageSmoothingEnabled = true;
  cctx.imageSmoothingQuality = "high";
  cctx.drawImage(result.canvas, rect.x, rect.y, rect.width, rect.height);

  const settings = getBgSettings();
  if (settings.mode !== "none" && settings.edge_band > 0) {
    const bandPx = Math.round(Math.min(rect.width, rect.height) * (settings.edge_band / 100));
    cctx.save();
    cctx.setLineDash([5, 4]);
    cctx.strokeStyle = "rgba(45, 212, 191, 0.9)";
    cctx.lineWidth = 1.4;
    cctx.strokeRect(
      rect.x + bandPx,
      rect.y + bandPx,
      Math.max(0, rect.width - bandPx * 2),
      Math.max(0, rect.height - bandPx * 2)
    );
    cctx.restore();
  }

  canvas.hidden = false;
  // Авто-хитбокс по обработанным пикселям (после удаления фона) — пунктирная рамка,
  // если ручной обрезки нет. Считаем по result.canvas, а не по оригиналу.
  let autoBox = null;
  try {
    const probe = document.createElement("canvas");
    probe.width = result.width; probe.height = result.height;
    const pctx = probe.getContext("2d", { willReadFrequently: true });
    pctx.drawImage(result.canvas, 0, 0);
    const probeData = pctx.getImageData(0, 0, result.width, result.height);
    autoBox = measureAlphaBox(probeData);
  } catch {}
  previewState = {
    img,
    originalPixels: result.original,
    width: result.width,
    height: result.height,
    rect,
    autoBox,
    dragBox: null,
  };
  UI.applyBgBtn.disabled = false;
  UI.pipetteBtn.disabled = false;
  UI.bgPreviewHint.textContent =
    settings.mode === "none"
      ? "Режим «Не удалять фон»: изображение не изменяется."
      : "Пунктирная рамка показывает границу зоны, в которой разрешена заливка.";
  updateHitboxUiFromStored();
}

async function applyBackgroundToActiveImage() {
  const info = images[activeEmotion];
  if (!info?.original || isVectorOrAnimated(info.ext)) return;
  UI.applyBgBtn.disabled = true;
  try {
    const img = await loadImage(info.original);
    const result = processRaster(img, 1600);
    const finalUrl = result.changed ? result.canvas.toDataURL("image/png") : info.original;
    await invoke("save_emotion_image", { emotion: activeEmotion, dataUrl: finalUrl, agentId: editingAgentId });
    const processed = await invoke("get_emotion_image", { emotion: activeEmotion, agentId: editingAgentId });
    images[activeEmotion].processed = processed || finalUrl;
    images[activeEmotion].ext = extFromDataUrl(images[activeEmotion].processed);
    updateEmotionCard(activeEmotion);
    renderSizePreview();
    await renderBackgroundPreview();
    await emitTo(`ov-${editingAgentId}`, "config-changed").catch(() => {});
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
    await invoke("save_original_image", { emotion, dataUrl, agentId: editingAgentId });

    let finalUrl = dataUrl;
    if (!isVectorOrAnimated(ext)) {
      const img = await loadImage(dataUrl);
      const result = processRaster(img, 1600);
      if (result.changed) finalUrl = result.canvas.toDataURL("image/png");
    }

    await invoke("save_emotion_image", { emotion, dataUrl: finalUrl, agentId: editingAgentId });
    const processed = await invoke("get_emotion_image", { emotion, agentId: editingAgentId });
    const original = await invoke("get_original_image", { emotion, agentId: editingAgentId });
    images[emotion] = {
      processed: processed || finalUrl,
      original: original || dataUrl,
      ext: extFromDataUrl(processed || finalUrl),
    };
    updateEmotionCard(emotion);
    selectEmotion(emotion);
    await emitTo(`ov-${editingAgentId}`, "config-changed").catch(() => {});
    showToast(`Изображение «${emotionName(emotion)}» сохранено`);
  } catch (error) {
    showToast(`Ошибка загрузки: ${error}`, true);
  }
}

async function resetImage(emotion) {
  try {
    await invoke("clear_emotion_image", { emotion, agentId: editingAgentId });
    images[emotion] = { processed: null, original: null, ext: "" };
    updateEmotionCard(emotion);
    if (activeEmotion === emotion) {
      renderSizePreview();
      await renderBackgroundPreview();
    }
    await emitTo(`ov-${editingAgentId}`, "config-changed").catch(() => {});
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

function syncEditingAgentToConfig() {
  if (!config) return;
  if (!Array.isArray(config.agents) || !config.agents.length) {
    config.agents = [{
      id: "main", name: "Glebus", created_at: Date.now(),
      size: 160, emotions: emotions.map((i) => ({ ...i })),
      background: getBgSettings(), images: {}, pos_x: null, pos_y: null,
      system_prompt: config.persona?.system_prompt || "", grumpy_mode: Boolean(config.persona?.grumpy_mode),
      last_chat_id: null,
    }];
  }
  let agent = config.agents.find((a) => a.id === editingAgentId);
  if (!agent) { agent = config.agents[0]; editingAgentId = agent.id; }
  agent.size = clamp(Number(UI.sizeSlider?.value) || agent.size || 160, 80, 350);
  agent.emotions = emotions.map((i) => ({ ...i }));
  agent.background = getBgSettings();
  if (!agent.images || typeof agent.images !== "object") agent.images = {};
  for (const emo of emotions) if (!(emo.id in agent.images)) agent.images[emo.id] = "";
  agent.system_prompt = UI.systemPrompt.value;
  agent.grumpy_mode = UI.grumpyMode.checked;
  // legacy-зеркало для совместимости старого пути main
  if (editingAgentId === "main") {
    config.character.size = agent.size;
    config.character.emotions = agent.emotions;
    config.character.background = agent.background;
    config.character.images = agent.images;
  }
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

  // Синхронизируем редактируемого агента из полей UI.
  const prevConfig = config;
  config = next;
  syncEditingAgentToConfig();
  const synced = structuredClone(config);
  config = prevConfig;
  next.agents = synced.agents;
  next.character = synced.character;

  next.persona.system_prompt = UI.systemPrompt.value;
  next.persona.grumpy_mode = UI.grumpyMode.checked;
  next.appearance = collectAppearance();
  next.privacy.clipboard_enabled = UI.clipboardToggle.checked;

  return next;
}

async function saveConfig(silent = true, opts = {}) {
  if (!config) return;
  config = collectConfig();
  try {
    const saved = await invoke("save_config", { config });
    config = saved;
    applyAppearance(config.appearance);
    const targets = opts.hitboxAgent ? [opts.hitboxAgent] : (runningInstances.length ? runningInstances : [editingAgentId]);
    for (const id of targets) {
      emitTo(`ov-${id}`, "config-changed").catch(() => {});
      if (!opts.hitboxAgent) emitTo(`chat-${id}`, "config-changed").catch(() => {});
    }
    if (!silent) showToast("Настройки сохранены");
    return saved;
  } catch (error) {
    showToast(`Ошибка сохранения: ${error}`, true);
    return null;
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

function bindSettings() {
  getVersion().then(v => { $("appVersion").textContent = "Версия " + v; }).catch(() => {});
  const openDataDir = $("openDataDir");
  openDataDir.addEventListener("click", async () => {
    try { await invoke("open_data_dir"); } catch (e) { showToast(`Не удалось открыть папку: ${e}`, true); }
  });
  const dialog = $("uninstallDialog");
  const confirm = $("confirmUninstall");
  const error = $("uninstallError");
  $("uninstallBtn").addEventListener("click", () => {
    $("keepData").checked = true;
    error.hidden = true;
    dialog.showModal();
  });
  $("cancelUninstall").addEventListener("click", () => dialog.close());
  confirm.addEventListener("click", async () => {
    confirm.disabled = true;
    try {
      await invoke("uninstall_app", { removeData: $("removeData").checked });
    } catch (e) {
      error.textContent = String(e);
      error.hidden = false;
      confirm.disabled = false;
    }
  });
}

// ---------------------------------------------------------------------------
// Права инструментов и белый список команд
// ---------------------------------------------------------------------------

function renderCardError(host, message, retry) {
  if (!host) return;
  host.replaceChildren();
  const wrap = document.createElement("div");
  wrap.className = "card-error";
  const text = document.createElement("p");
  text.textContent = message;
  const btn = document.createElement("button");
  btn.type = "button";
  btn.className = "btn mini ghost";
  btn.textContent = "Повторить загрузку";
  btn.addEventListener("click", () => {
    btn.disabled = true;
    retry()
      .catch((error) => showToast(`Не удалось загрузить настройки: ${error}`, true))
      .finally(() => { btn.disabled = false; });
  });
  wrap.append(text, btn);
  host.appendChild(wrap);
}

async function reloadConfigAndRerender() {
  config = await invoke("load_config");
  editingAgentId = agentById(editingAgentId)?.id || "main";
  await bootstrapData();
  showToast("Настройки загружены");
}

function renderPermissionsCard() {
  if (!config) {
    renderCardError(UI.toolPermRows, "Агенты не загружены: не удалось прочитать config.json.", reloadConfigAndRerender);
    return;
  }
  const agents = config.agents || [];
  if (!agents.length) {
    UI.toolPermRows.replaceChildren();
    const empty = document.createElement("p");
    empty.className = "muted allow-empty";
    empty.textContent = "Агентов пока нет — создайте первого на вкладке «Агенты».";
    UI.toolPermRows.appendChild(empty);
    return;
  }
  if (UI.toolPermHint) UI.toolPermHint.hidden = !agents.some(hasPartialPermissions);
  const selected = UI.toolPermAgent.value;
  UI.toolPermAgent.replaceChildren(
    ...agents.map((agent) => {
      const option = document.createElement("option");
      option.value = agent.id;
      option.textContent = agent.name || agent.id;
      return option;
    })
  );
  if (agents.some((agent) => agent.id === selected)) UI.toolPermAgent.value = selected;
  renderToolPermRows();
}

function renderToolPermRows() {
  const agents = config?.agents || [];
  const agent = agents.find((a) => a.id === UI.toolPermAgent.value) || agents[0];
  if (!agent) {
    UI.toolPermRows.replaceChildren();
    return;
  }
  if (UI.toolPermAgent.value !== agent.id) UI.toolPermAgent.value = agent.id;
  const perms = normalizeToolPermissions(agent.tool_permissions);
  UI.toolPermRows.replaceChildren();
  for (const tool of TOOLS) {
    const { row, select } = createToolPermissionRow(tool, perms[tool.id]);
    select.addEventListener("change", () => {
      saveToolPermission(select, {
        agentId: agent.id,
        toolId: tool.id,
        invoke,
        onError: (error) => showToast(`Не удалось сохранить право «${tool.label}»: ${error}`, true),
      });
    });
    UI.toolPermRows.appendChild(row);
  }
}

function showAllowlistError(message) {
  if (!UI.allowlistError) return;
  if (!message) {
    UI.allowlistError.hidden = true;
    UI.allowlistError.textContent = "";
    return;
  }
  UI.allowlistError.textContent = message;
  UI.allowlistError.hidden = false;
}

function renderAllowlistCard() {
  if (!config) {
    renderCardError(UI.allowlistRows, "Белый список не загружен: не удалось прочитать config.json.", reloadConfigAndRerender);
    return;
  }
  allowlistController = createAllowlistController({
    host: UI.allowlistRows,
    entries: config.command_allowlist,
    invoke,
    onValidationError: (message) => showAllowlistError(message),
    onSaveError: (error) => showToast(`Не удалось сохранить белый список: ${error}`, true),
    onSaved: () => {
      showAllowlistError("");
      showToast("Белый список команд обновлён");
    },
  });
  allowlistController.render();
}

async function addAllowlistEntry() {
  const result = toAllowlistEntry(UI.newAllowExe.value, UI.newAllowArgs.value);
  if (result.error) {
    UI.newAllowExe.classList.add("invalid");
    UI.newAllowExe.setAttribute("title", result.error);
    showAllowlistError(result.error);
    return;
  }
  UI.newAllowExe.classList.remove("invalid");
  const added = await allowlistController?.add(result.entry);
  if (added) {
    UI.newAllowExe.value = "";
    UI.newAllowArgs.value = "";
  }
}

// ---------------------------------------------------------------------------
// Поддержка проекта
// ---------------------------------------------------------------------------

function selectElementText(el) {
  if (!el || !document.createRange) return;
  const range = document.createRange();
  range.selectNodeContents(el);
  const selection = window.getSelection();
  selection?.removeAllRanges();
  selection?.addRange(range);
}

/** Копирует ровно ту строку, что показана на карточке; успех — только после записи. */
async function copySupportAddress(wallet) {
  try {
    await invoke("copy_text_to_clipboard", { text: wallet.address });
    showToast(`Адрес ${wallet.label} скопирован в буфер обмена`);
  } catch (error) {
    showToast(`Не удалось скопировать: ${error} — выделите адрес и скопируйте вручную`, true);
    selectElementText(UI.supportWallets?.querySelector(`[data-wallet="${wallet.id}"] .support-address`));
  }
}

function bindTabs() {
  document.querySelectorAll(".rail-btn[data-tab]").forEach((btn) => {
    btn.addEventListener("click", () => switchTab(btn.dataset.tab));
  });
}

function renderAgentSelects() {
  const agents = config?.agents || [];
  const fill = (select, withAll) => {
    if (!select) return;
    const prev = select.value;
    select.innerHTML = "";
    if (withAll) {
      const o = document.createElement("option"); o.value = "all"; o.textContent = "Все агенты"; select.appendChild(o);
    }
    for (const a of agents) {
      const o = document.createElement("option"); o.value = a.id; o.textContent = a.name || a.id; select.appendChild(o);
    }
    if (prev && ([...select.options].some((o) => o.value === prev))) select.value = prev;
  };
  fill(UI.launchAgentSelect, false);
  fill(UI.editorAgentSelect, false);
  fill(UI.dialogsAgentFilter, true);
  if (UI.editorAgentSelect) UI.editorAgentSelect.value = editingAgentId;
  if (UI.launchAgentSelect && !UI.launchAgentSelect.value && agents.length) UI.launchAgentSelect.value = editingAgentId;
  if (UI.agentsCount) UI.agentsCount.textContent = `Агентов: ${agents.length}`;
}

function uniqueAgentId() {
  const used = new Set((config?.agents || []).map((a) => a.id));
  let i = 2;
  while (used.has(`agent${i}`)) i++;
  return `agent${i}`;
}

function normalizeAgentName(name) {
  return String(name || "").replace(/\s+/g, " ").trim().slice(0, 48);
}

function agentNameTaken(name, exceptId) {
  const norm = normalizeAgentName(name).toLowerCase();
  if (!norm) return false;
  return (config?.agents || []).some((a) => a.id !== exceptId && normalizeAgentName(a.name).toLowerCase() === norm);
}

async function createAgent(name) {
  const clean = normalizeAgentName(name) || `Агент ${(config?.agents?.length || 0) + 1}`;
  if (agentNameTaken(clean)) {
    showToast(`Агент с именем «${clean}» уже istnieje — выберите другое имя`, true);
    return;
  }
  const base = agentById(editingAgentId) || config?.agents?.[0];
  const agent = {
    id: uniqueAgentId(), name: clean, created_at: Date.now(),
    size: base?.size || 160,
    emotions: structuredClone(base?.emotions?.length ? base.emotions : emotions),
    background: structuredClone(base?.background || getBgSettings()),
    images: {}, pos_x: null, pos_y: null,
    system_prompt: base?.system_prompt || UI.systemPrompt.value || "",
    grumpy_mode: Boolean(base?.grumpy_mode ?? UI.grumpyMode.checked),
    last_chat_id: null,
  };
  for (const e of agent.emotions) agent.images[e.id] = structuredClone(base?.images?.[e.id] || "");
  config.agents = [...(config.agents || []), agent];
  editingAgentId = agent.id;
  await saveConfig(true);
  applyConfigToUi(config);
  await loadAllImages();
  renderSizePreview();
  await renderBackgroundPreview();
  renderAgentsList();
  showToast(`Агент «${clean}» создан`);
}

async function deleteEditingAgent() {
  const agents = config?.agents || [];
  if (agents.length <= 1) { showToast("Нельзя удалить последнего агента", true); return; }
  const victim = agentById(editingAgentId);
  if (!victim) return;
  if (!confirm(`Удалить агента «${victim.name}»? Его чаты останутся в истории, но сам профиль будет удалён.`)) return;
  if (isRunning(victim.id)) { try { await invoke("stop_agent", { agentId: victim.id }); } catch {} }
  config.agents = agents.filter((a) => a.id !== victim.id);
  editingAgentId = config.agents[0].id;
  await saveConfig(true);
  applyConfigToUi(config);
  await loadAllImages();
  renderSizePreview();
  await renderBackgroundPreview();
  await refreshRunning();
  showToast(`Агент «${victim.name}» удалён`);
}

function renderAgentsList() {
  const hostEl = UI.agentsList;
  if (!hostEl) return;
  const agents = config?.agents || [];
  hostEl.innerHTML = "";
  for (const a of agents) {
    const row = document.createElement("div");
    row.className = "agent-row";
    const dot = document.createElement("span");
    dot.className = "status-dot" + (isRunning(a.id) ? " on" : "");
    const mainEl = document.createElement("div");
    mainEl.className = "agent-row-main";
    const nm = document.createElement("div"); nm.className = "agent-row-name"; nm.textContent = a.name || a.id;
    const sub = document.createElement("small");
    sub.textContent = `${isRunning(a.id) ? "запущен" : "остановлен"} · эмоций: ${(a.emotions || []).length} · создан ${formatDateTime(a.created_at)}`;
    mainEl.append(nm, sub);
    const acts = document.createElement("div");
    acts.className = "agent-row-actions";
    const editBtn = mkBtn("Редактировать", "mini ghost", () => { editingAgentId = a.id; applyConfigToUi(config); loadAllImages().then(renderSizePreview); renderBackgroundPreview(); switchTab("editor"); });
    const launchBtn = mkBtn(isRunning(a.id) ? "Перезапустить" : "Запустить", "mini primary", async () => { await launchAgent(a.id, "continue"); });
    const stopBtn = mkBtn("Остановить", "mini danger-icon", async () => {
      try { await invoke("stop_agent", { agentId: a.id }); } catch (e) { showToast(String(e), true); }
      await refreshRunning();
    });
    stopBtn.disabled = !isRunning(a.id);
    const chatBtn = mkBtn("Чат", "mini", async () => { try { await invoke("show_chat", { instanceId: a.id }); } catch {} });
    acts.append(editBtn, launchBtn, stopBtn, chatBtn);
    row.append(dot, mainEl, acts);
    hostEl.appendChild(row);
  }
  if (UI.agentsCount) UI.agentsCount.textContent = `Агентов: ${agents.length}`;
}

function renderRunningList() {
  const el = UI.runningList;
  if (!el) return;
  el.innerHTML = "";
  if (!runningInstances.length) { el.innerHTML = `<span class="muted">Никто не запущен</span>`; return; }
  for (const id of runningInstances) {
    const a = agentById(id);
    const row = document.createElement("div");
    row.className = "running-row";
    const mainEl = document.createElement("div"); mainEl.className = "agent-row-main";
    const nm = document.createElement("div"); nm.className = "agent-row-name"; nm.textContent = a?.name || id;
    const sub = document.createElement("small"); sub.textContent = `Идентификатор: ${id}`;
    mainEl.append(nm, sub);
    const stopBtn = mkBtn("Остановить", "mini danger-icon", async () => { try { await invoke("stop_agent", { agentId: id }); } catch {} await refreshRunning(); });
    const chatBtn = mkBtn("Открыть чат", "mini", async () => { try { await invoke("show_chat", { instanceId: id }); } catch {} });
    row.append(mainEl, chatBtn, stopBtn);
    el.appendChild(row);
  }
}

function mkBtn(label, cls, onClick) {
  const b = document.createElement("button");
  b.type = "button"; b.className = `btn ${cls}`; b.textContent = label;
  b.addEventListener("click", onClick);
  return b;
}

async function launchAgent(agentId, mode) {
  await saveConfig(true);
  const id = agentId || UI.launchAgentSelect?.value || editingAgentId;
  try {
    if (mode === "fresh") {
      await invoke("create_chat", { agentId: id });
    }
    await invoke("launch_agent", { agentId: id });
    await refreshRunning();
    showToast(`Агент «${agentById(id)?.name || id}» запущен`);
  } catch (e) { showToast(`Не удалось запустить: ${e}`, true); }
}

async function loadDialogs() {
  try { allChatsCache = await invoke("list_chats"); } catch { allChatsCache = []; }
  renderDialogs();
}

function renderDialogs() {
  const filter = UI.dialogsAgentFilter?.value || "all";
  const list = (allChatsCache || []).filter((c) => filter === "all" || (c.agentId || "main") === filter);
  const totalMessages = list.reduce((n, c) => n + (Array.isArray(c.messages) ? c.messages.length : 0), 0);
  const totalIn = list.reduce((n, c) => n + (Number(c.inputTokens) || 0), 0);
  const totalOut = list.reduce((n, c) => n + (Number(c.outputTokens) || 0), 0);
  const totalCost = list.reduce((n, c) => n + (Number(c.cost) || 0), 0);
  if (UI.dlgTotalChats) UI.dlgTotalChats.textContent = String(list.length);
  if (UI.dlgTotalMessages) UI.dlgTotalMessages.textContent = String(totalMessages);
  if (UI.dlgTotalTokens) UI.dlgTotalTokens.textContent = `${formatTokens(totalIn)} / ${formatTokens(totalOut)}`;
  if (UI.dlgTotalCost) UI.dlgTotalCost.textContent = formatCost(totalCost);

  const hostEl = UI.dialogsList;
  if (!hostEl) return;
  hostEl.innerHTML = "";
  if (!list.length) { hostEl.innerHTML = `<div class="muted">Диалогов пока нет.</div>`; return; }
  for (const chat of list) {
    const agent = agentById(chat.agentId || "main");
    const row = document.createElement("div");
    row.className = "dialog-row";
    const mainEl = document.createElement("div"); mainEl.className = "dialog-row-main";
    const t = document.createElement("div"); t.className = "dialog-row-title"; t.textContent = chat.title || "Новый диалог";
    const sub = document.createElement("small");
    const cnt = Array.isArray(chat.messages) ? chat.messages.length : 0;
    sub.textContent = `${agent?.name || chat.agentId || "main"} · ${cnt} сообщ. · ${formatTokens(chat.inputTokens || 0)} / ${formatTokens(chat.outputTokens || 0)} · ${formatCost(chat.cost || 0)} · ${formatDateTime(chat.updated_at)}`;
    mainEl.append(t, sub);
    const acts = document.createElement("div"); acts.className = "dialog-row-actions";
    const openBtn = mkBtn("Открыть", "mini ghost", async () => {
      // Открываем чат именно этого агента; чат сам подхватит last_chat из конфига после save_chat в нём — здесь просто показываем окно.
      config.agents = (config.agents || []).map((a) => a.id === (chat.agentId || "main") ? { ...a, last_chat_id: chat.id } : a);
      await invoke("save_config", { config }).catch(() => {});
      await invoke("launch_agent", { agentId: chat.agentId || "main" }).catch(() => {});
      await invoke("show_chat", { instanceId: chat.agentId || "main" }).catch(() => {});
      await refreshRunning();
    });
    const delBtn = mkBtn("Удалить", "mini danger-icon", async () => {
      if (!confirm(`Удалить диалог «${chat.title || "Новый диалог"}»?`)) return;
      try { await invoke("delete_chat", { chatId: chat.id }); } catch {}
      await loadDialogs();
    });
    acts.append(openBtn, delBtn);
    row.append(mainEl, acts);
    hostEl.appendChild(row);
  }
}

function collectAppearance() {
  const cur = normalizeAppearance(config?.appearance);
  const val = (el, fb) => (el?.value ? String(el.value).toUpperCase() : fb);
  return normalizeAppearance({
    ...cur,
    preset: UI.appearancePreset?.value || cur.preset,
    accent: val(UI.appearanceAccent, cur.accent),
    bg: val(UI.appearanceBg, cur.bg),
    panel: val(UI.appearancePanel, cur.panel),
    text: val(UI.appearanceText, cur.text),
    chat_bg: val(UI.appearanceChatBg, cur.chat_bg),
    chat_user: val(UI.appearanceChatUser, cur.chat_user),
    chat_assistant: val(UI.appearanceChatAssistant, cur.chat_assistant),
    chat_pos: UI.appearanceChatPos?.value || cur.chat_pos,
    thought_pos: UI.appearanceThoughtPos?.value || cur.thought_pos,
    chat_width: clamp(Number(UI.appearanceChatWidth?.value) || cur.chat_width, 320, 640),
    chat_height: clamp(Number(UI.appearanceChatHeight?.value) || cur.chat_height, 380, 760),
    font_size: clamp(Number(UI.appearanceFontSize?.value) || cur.font_size, 12, 18),
    radius: clamp(Number(UI.appearanceRadius?.value) || cur.radius, 4, 28),
  });
}

function renderAppearanceUi(a) {
  const setColor = (input, hexEl, value) => { if (input) input.value = value.toLowerCase(); if (hexEl) hexEl.textContent = value.toUpperCase(); };
  if (UI.appearancePreset) UI.appearancePreset.value = a.preset;
  setColor(UI.appearanceAccent, UI.appearanceAccentHex, a.accent);
  setColor(UI.appearanceBg, UI.appearanceBgHex, a.bg);
  setColor(UI.appearancePanel, UI.appearancePanelHex, a.panel);
  setColor(UI.appearanceText, UI.appearanceTextHex, a.text);
  setColor(UI.appearanceChatBg, UI.appearanceChatBgHex, a.chat_bg);
  setColor(UI.appearanceChatUser, UI.appearanceChatUserHex, a.chat_user);
  setColor(UI.appearanceChatAssistant, UI.appearanceChatAssistantHex, a.chat_assistant);
  if (UI.appearanceChatPos) UI.appearanceChatPos.value = a.chat_pos;
  if (UI.appearanceThoughtPos) UI.appearanceThoughtPos.value = a.thought_pos;
  if (UI.appearanceChatWidth) { UI.appearanceChatWidth.value = a.chat_width; if (UI.appearanceChatWidthValue) UI.appearanceChatWidthValue.textContent = a.chat_width; }
  if (UI.appearanceChatHeight) { UI.appearanceChatHeight.value = a.chat_height; if (UI.appearanceChatHeightValue) UI.appearanceChatHeightValue.textContent = a.chat_height; }
  if (UI.appearanceFontSize) { UI.appearanceFontSize.value = a.font_size; if (UI.appearanceFontSizeValue) UI.appearanceFontSizeValue.textContent = a.font_size; }
  if (UI.appearanceRadius) { UI.appearanceRadius.value = a.radius; if (UI.appearanceRadiusValue) UI.appearanceRadiusValue.textContent = a.radius; }
  applyAppearance(a);
}

function onAppearanceInput() {
  const next = collectAppearance();
  renderAppearanceUi(next);
  autoSave();
}

function bindEvents() {
  UI.saveBtn.addEventListener("click", () => saveConfig(false));

  UI.addAgentBtn?.addEventListener("click", () => createAgent(UI.newAgentName?.value));
  UI.newAgentName?.addEventListener("keydown", (e) => { if (e.key === "Enter") createAgent(UI.newAgentName.value); });

  UI.launchAgentBtn?.addEventListener("click", () => launchAgent(UI.launchAgentSelect?.value, UI.launchChatMode?.value || "continue"));
  UI.launchAllBtn?.addEventListener("click", async () => {
    await saveConfig(true);
    for (const a of config?.agents || []) {
      try { await invoke("launch_agent", { agentId: a.id }); } catch {}
    }
    await refreshRunning();
    showToast("Запущены все агенты");
  });
  UI.refreshDialogsBtn?.addEventListener("click", () => loadDialogs());
  UI.dialogsAgentFilter?.addEventListener("change", renderDialogs);

  UI.editorAgentSelect?.addEventListener("change", async () => {
    editingAgentId = UI.editorAgentSelect.value;
    applyConfigToUi(config);
    await loadAllImages();
    renderSizePreview();
    await renderBackgroundPreview();
  });
  UI.renameAgentBtn?.addEventListener("click", async () => {
    const name = normalizeAgentName(UI.editorAgentName?.value || "");
    const agent = agentById(editingAgentId);
    if (!agent || !name) return;
    if (agentNameTaken(name, agent.id)) {
      showToast(`Агент с именем «${name}» уже существует — выберите другое имя`, true);
      UI.editorAgentName.value = agent.name;
      return;
    }
    agent.name = name;
    await saveConfig(true);
    renderAgentSelects();
    renderAgentsList();
    showToast(`Агент переименован в «${name}»`);
  });
  UI.deleteAgentBtn?.addEventListener("click", deleteEditingAgent);

  UI.appearancePreset?.addEventListener("change", () => {
    const preset = APPEARANCE_PRESETS[UI.appearancePreset.value];
    if (preset) {
      if (config) {
        config.appearance = normalizeAppearance({ ...preset, preset: UI.appearancePreset.value, chat_pos: config.appearance?.chat_pos, thought_pos: config.appearance?.thought_pos, chat_width: config.appearance?.chat_width, chat_height: config.appearance?.chat_height, font_size: config.appearance?.font_size, radius: config.appearance?.radius });
        renderAppearanceUi(config.appearance);
      }
    }
    autoSave();
  });
  for (const el of [UI.appearanceAccent, UI.appearanceBg, UI.appearancePanel, UI.appearanceText, UI.appearanceChatBg, UI.appearanceChatUser, UI.appearanceChatAssistant]) {
    el?.addEventListener("input", onAppearanceInput);
  }
  for (const el of [UI.appearanceChatPos, UI.appearanceThoughtPos]) el?.addEventListener("change", onAppearanceInput);
  for (const [el, valEl] of [[UI.appearanceChatWidth, UI.appearanceChatWidthValue], [UI.appearanceChatHeight, UI.appearanceChatHeightValue], [UI.appearanceFontSize, UI.appearanceFontSizeValue], [UI.appearanceRadius, UI.appearanceRadiusValue]]) {
    el?.addEventListener("input", () => { if (valEl) valEl.textContent = el.value; onAppearanceInput(); });
  }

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

  // --- Хитбокс: ползунки, кнопки, drag углов на превью ---
  const onHitboxSlider = debounce(async () => {
    if (!previewState) return;
    const box = hitboxFromSliders();
    previewState.dragBox = box;
    drawHitboxFrame(box);
    await commitHitbox(box, { applyAll: Boolean(UI.hitboxApplyAll?.checked) });
  }, 260);
  for (const el of [UI.hitboxLeft, UI.hitboxRight, UI.hitboxTop, UI.hitboxBottom]) {
    el?.addEventListener("input", () => {
      const pct = (slider, valEl) => { if (valEl) valEl.textContent = slider.value; };
      pct(UI.hitboxLeft, UI.hitboxLeftValue);
      pct(UI.hitboxRight, UI.hitboxRightValue);
      pct(UI.hitboxTop, UI.hitboxTopValue);
      pct(UI.hitboxBottom, UI.hitboxBottomValue);
      onHitboxSlider();
    });
  }
  UI.hitboxApplyAll?.addEventListener("change", async () => {
    // Переключаем режим: текущий хитбокс переезжает в crop_all или обратно в crop[emotion].
    const box = currentStoredHitbox();
    if (UI.hitboxApplyAll.checked && box) await commitHitbox(box, { applyAll: true });
    else updateHitboxUiFromStored();
  });
  UI.hitboxAutoBtn?.addEventListener("click", async () => {
    const box = previewState?.autoBox || null;
    await commitHitbox(box, { applyAll: Boolean(UI.hitboxApplyAll?.checked) });
    showToast(box ? "Автоматически рассчитанный хитбокс сохранён" : "Не удалось определить границы. Приложение рассчитает их при показе агента.");
  });
  UI.hitboxResetBtn?.addEventListener("click", async () => {
    await commitHitbox(null, { applyAll: Boolean(UI.hitboxApplyAll?.checked) });
    showToast("Обрезка сброшена. Хитбокс определяется автоматически.");
  });
  UI.bgPreviewHost.addEventListener("pointermove", onHitboxPointerMove);
  UI.bgPreviewHost.addEventListener("pointerup", onHitboxPointerUp);
  UI.bgPreviewHost.addEventListener("pointercancel", onHitboxPointerUp);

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
    UI.pipetteBtn.textContent = `Пипетка: ${pipetteActive ? "вкл." : "выкл."}`;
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
    UI.pipetteBtn.textContent = "Пипетка: выкл.";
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

  UI.toolPermAgent?.addEventListener("change", renderToolPermRows);
  UI.addAllowBtn?.addEventListener("click", () => addAllowlistEntry());
  for (const el of [UI.newAllowExe, UI.newAllowArgs]) {
    el?.addEventListener("keydown", (event) => {
      if (event.key === "Enter") {
        event.preventDefault();
        addAllowlistEntry();
      }
    });
  }

  UI.sessionReset.addEventListener("click", async () => {
    try {
      const session = await invoke("reset_session_usage");
      updateSession(session);
      emitTo("chat-main", "usage-updated", session).catch(() => {});
      for (const id of runningInstances) emitTo(`chat-${id}`, "usage-updated", session).catch(() => {});
      showToast("Статистика сессии сброшена");
    } catch (error) {
      showToast(`Ошибка сброса статистики: ${error}`, true);
    }
  });
}

init();
