import { invoke } from "@tauri-apps/api/core";
import { emitTo, listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { open } from "@tauri-apps/plugin-dialog";
import { openUrl } from "@tauri-apps/plugin-opener";
import { marked } from "marked";
import DOMPurify from "dompurify";
import hljs from "highlight.js/lib/common";
import "highlight.js/styles/github-dark.min.css";

import {
  extractAtMentions,
  formatCommandsHelp,
  matchAtMention,
  matchSlashArgAutocomplete,
  matchSlashAutocomplete,
  parseSlashInput,
  tokenizeAtMentions,
} from "./chatCommands.js";
import { TOOLS, formatWorkingDirShort, normalizeToolPermissions } from "./hubTools.js";
import { applyDomTranslations, getLang, normalizeLang, setLang, t } from "./i18n.js";
import {
  agentEmotions,
  agentName,
  applyAppearance,
  clamp,
  debounce,
  formatCost,
  formatTokens,
  getInstanceContext,
  normalizeAppearance,
  parseEmotionTag,
  stripEmotionTag,
} from "./shared.js";

const $ = (id) => document.getElementById(id);
const ctx = getInstanceContext();
const INSTANCE_ID = ctx.instanceId;
const OVERLAY_LABEL = ctx.overlayLabel;
const appWindow = getCurrentWindow();

const ICON_CLOSE = `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M6 6l12 12M18 6 6 18"/></svg>`;
const ICON_FOLDER = `<svg class="inline-chat-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7Z"/></svg>`;
const ICON_SHIELD = `<svg class="perm-card-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 3 5 6v6c0 4.5 3 7.7 7 9 4-1.3 7-4.5 7-9V6l-7-3Z"/><path d="M12 8.5v4.2"/><circle cx="12" cy="15.8" r="0.6" fill="currentColor" stroke="none"/></svg>`;
const ICON_FILE = `<svg class="inline-chat-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8l-5-5Z"/><path d="M14 3v5h5"/></svg>`;

const CONTEXT_RING_CIRCUMFERENCE = 2 * Math.PI * 8.5;

const UI = {
  messages: $("messages"),
  emptyState: $("emptyState"),
  emptyText: $("emptyText"),
  input: $("input"),
  inputHighlight: $("inputHighlight"),
  composerAttachments: $("composerAttachments"),
  contextRingWrap: $("contextRingWrap"),
  contextRingFill: $("contextRingFill"),
  contextTooltip: $("contextTooltip"),
  sendBtn: $("sendBtn"),
  agentName: $("agentName"),
  agentDot: $("agentDot"),
  modelPill: $("modelPill"),
  effortPill: $("effortPill"),
  sessionMini: $("sessionMini"),
  newChatBtn: $("newChatBtn"),
  chatsBtn: $("chatsBtn"),
  chatsPanel: $("chatsPanel"),
  chatsList: $("chatsList"),
  closeChatsBtn: $("closeChatsBtn"),
  chatTitleInput: $("chatTitleInput"),
  renameBtn: $("renameBtn"),
  autoTitleBtn: $("autoTitleBtn"),
  workDirBtn: $("workDirBtn"),
  workDirPath: $("workDirPath"),
  clearWorkDirBtn: $("clearWorkDirBtn"),
  hubBtn: $("hubBtn"),
  closeChatBtn: $("closeChatBtn"),
  autocompletePopup: $("autocompletePopup"),
};

let config = null;
let chats = [];
let currentChat = null;
let busy = false;
let initialized = false;

// Live turn state (activity timeline + inline permission cards)
let liveActivity = null;
const pendingPermCards = new Map();
// Undo/redo stack per dialog
const redoStacks = new Map();
// Clipboard-pasted attachments pending send: [{ id, kind: "image"|"file", name, dataUrl?, content? }]
let pastedItems = [];
let pasteSeq = 0;

// Autocomplete state for "/" commands, command arguments, and "@" files
let acState = null; // { mode: "slash"|"arg"|"file", start, end, items: [...], index: 0, emptyText }
let fileSearchSeq = 0;

marked.setOptions({ gfm: true, breaks: true });

async function init() {
  try { config = await invoke("load_config"); } catch { config = null; }
  applyLanguage();
  applyAppearance(config?.appearance);
  renderAgent();
  renderModel();
  updateSession(config?.session || {});
  bindResizeHandles();
  bindEvents();
  await loadChats();
  await openLastOrNewChat();
  initialized = true;

  await listen("usage-updated", (event) => updateSession(event.payload || {}));

  await listen("config-changed", async () => {
    try {
      config = await invoke("load_config");
      applyLanguage();
      applyAppearance(config?.appearance);
      renderAgent();
      renderModel();
      renderWorkingDir();
      renderChatsList();
      updateContextRing();
    } catch {}
  });

  await listen("chats-changed", async () => {
    await loadChats();
    if (currentChat?.id) {
      const fresh = chats.find((c) => c.id === currentChat.id);
      if (fresh) {
        currentChat = { ...currentChat, working_dir: fresh.working_dir ?? null, title: fresh.title };
        renderWorkingDir();
        displayTitle(fresh.title);
      } else {
        // Текущий диалог был удалён (например, из Хаба) — сразу переключаемся или очищаем окно чата.
        if (chats.length) {
          await selectChat(chats[0].id, { focus: false });
        } else {
          currentChat = null;
          renderCurrentChat();
        }
      }
    }
    renderChatsList();
    updateContextRing();
  });

  await listen("chat-activity", (event) => {
    if (!busy || !liveActivity || !event.payload) return;
    liveActivity.pushEvent(event.payload);
    scrollToBottom(false);
  });

  await listen("permission-request", (event) => {
    if (!event.payload?.requestId) return;
    renderPermissionCard(event.payload);
  });

  await listen("permission-resolved", (event) => {
    const { requestId, decision } = event.payload || {};
    if (requestId) resolvePermissionCard(requestId, decision);
  });
}

function applyLanguage() {
  const lang = setLang(normalizeLang(config?.language));
  applyDomTranslations(document, lang);
  renderAgent();
  renderModel();
  renderWorkingDir();
  updateContextRing();
}

function bindResizeHandles() {
  document.querySelectorAll(".resize-handle[data-resize]").forEach((el) => {
    el.addEventListener("pointerdown", (event) => {
      if (event.button !== 0) return;
      event.preventDefault();
      appWindow.startResizeDragging(el.dataset.resize).catch(() => {});
    });
  });

  const persistWindowSize = debounce(() => {
    if (!initialized) return;
    const w = Math.round(window.innerWidth);
    const h = Math.round(window.innerHeight);
    if (w >= 320 && h >= 380) {
      // Передаём instanceId, чтобы Rust сразу отодвинул чат от спрайта агента и убрал перекрытие.
      invoke("set_chat_size", { width: w, height: h, instanceId: INSTANCE_ID }).catch(() => {});
    }
  }, 220);

  window.addEventListener("resize", () => {
    fitTitle();
    persistWindowSize();
  });
}

function currentAgent() {
  return (config?.agents || []).find((a) => a.id === INSTANCE_ID) || config?.agents?.[0] || null;
}

function getContextWindow() {
  const agent = currentAgent();
  return clamp(Number(agent?.context_window ?? config?.api?.context_window) || 128000, 4096, 2000000);
}

function estimateTokensFromText(text) {
  const len = String(text || "").length;
  return len ? Math.ceil(len / 4) : 0;
}

function formatCompactTokens(n) {
  const val = Math.max(0, Number(n) || 0);
  if (val >= 1_000_000) return `${(val / 1_000_000).toFixed(1)}M`;
  if (val >= 1_000) return `${(val / 1_000).toFixed(1)}K`;
  return String(Math.round(val));
}

function computeUsedContextTokens() {
  const msgs = historyOf(currentChat);
  if (!msgs.length) return 0;
  const recorded = Number(currentChat?.lastContextTokens) || 0;
  if (recorded > 0) return recorded;
  const sysTokens = estimateTokensFromText(currentAgent()?.system_prompt || config?.persona?.system_prompt || "");
  const msgTokens = msgs.reduce((sum, m) => sum + estimateTokensFromText(m.content) + 8, 0);
  return sysTokens + msgTokens;
}

function updateContextRing() {
  if (!UI.contextRingFill || !UI.contextTooltip || !UI.contextRingWrap) return;
  const maxTokens = getContextWindow();
  const used = computeUsedContextTokens();
  const ratio = Math.min(1, Math.max(0, used / maxTokens));
  const offset = CONTEXT_RING_CIRCUMFERENCE * (1 - ratio);
  UI.contextRingFill.style.strokeDasharray = `${CONTEXT_RING_CIRCUMFERENCE.toFixed(2)}`;
  UI.contextRingFill.style.strokeDashoffset = `${offset.toFixed(2)}`;
  UI.contextRingWrap.classList.toggle("warn", ratio >= 0.78 && ratio < 0.94);
  UI.contextRingWrap.classList.toggle("danger", ratio >= 0.94);
  UI.contextTooltip.textContent = t("chat.context.tooltip", {
    used: formatCompactTokens(used),
    max: formatCompactTokens(maxTokens),
  });
}

function trimHistoryToContext(messages, maxTokens, reserveTokens = 4096) {
  const budget = Math.max(2048, Math.floor(maxTokens * 0.85) - reserveTokens);
  const kept = [];
  let used = 0;
  for (let i = messages.length - 1; i >= 0; i--) {
    const m = messages[i];
    const est = typeof m.content === "string"
      ? estimateTokensFromText(m.content) + 8
      : 1200; // multimodal image + text estimate
    if (kept.length > 0 && used + est > budget) break;
    kept.unshift(m);
    used += est;
  }
  return kept;
}

function renderAgent() {
  const name = agentName(config, INSTANCE_ID);
  if (UI.agentName) UI.agentName.textContent = name;
  const a = normalizeAppearance(config?.appearance);
  if (UI.agentDot) UI.agentDot.style.background = a.accent;
  if (UI.emptyText) UI.emptyText.textContent = t("chat.empty_greeting", { name });
}

function renderModel() {
  const model = config?.api?.model || t("chat.no_model");
  if (UI.modelPill) {
    UI.modelPill.textContent = model;
    UI.modelPill.title = t("chat.model_tip");
  }
  const effort = String(config?.api?.reasoning_effort || "off").trim();
  if (UI.effortPill) {
    if (effort && effort.toLowerCase() !== "off") {
      UI.effortPill.textContent = `effort: ${effort}`;
      UI.effortPill.title = "/effort";
      UI.effortPill.hidden = false;
    } else {
      UI.effortPill.hidden = true;
    }
  }
}

function updateSession(session) {
  const input = session.inputTokens ?? session.input_tokens ?? 0;
  const output = session.outputTokens ?? session.output_tokens ?? 0;
  const cost = session.cost ?? 0;
  if (UI.sessionMini) UI.sessionMini.textContent = `${formatTokens(input)} / ${formatTokens(output)} · ${formatCost(cost)}`;
}

function historyOf(chat) {
  return Array.isArray(chat?.messages) ? chat.messages : [];
}

async function loadChats() {
  try {
    const all = await invoke("list_chats");
    chats = (Array.isArray(all) ? all : []).filter((c) => (c.agentId || "main") === INSTANCE_ID);
  } catch { chats = []; }
  renderChatsList();
}

async function openLastOrNewChat() {
  await loadChats();
  const agent = (config?.agents || []).find((a) => a.id === INSTANCE_ID);
  const lastId = agent?.lastChatId || agent?.last_chat_id;
  let target = lastId ? chats.find((c) => c.id === lastId) : null;
  target = target || chats[0] || null;
  if (!target) {
    try { target = await invoke("create_chat", { agentId: INSTANCE_ID }); } catch { target = null; }
    if (target) chats.unshift(target);
  }
  if (target) await selectChat(target.id, { focus: false });
  else { currentChat = null; renderCurrentChat(); }
}

async function selectChat(chatId, opts = {}) {
  const found = chats.find((c) => c.id === chatId) || await invoke("get_chat", { chatId }).catch(() => null);
  if (!found) return;
  currentChat = found;
  renderCurrentChat();
  renderChatsList();
  if (opts.focus !== false) UI.input.focus();
}

async function ensureCurrentChat() {
  if (currentChat?.id) return currentChat;
  const created = await invoke("create_chat", { agentId: INSTANCE_ID });
  currentChat = created;
  chats = [created, ...chats.filter((c) => c.id !== created.id)];
  renderChatsList();
  renderCurrentChat();
  return created;
}

function fitTitle() {
  const field = UI.chatTitleInput;
  field.style.height = "auto";
  field.style.height = `${field.scrollHeight + 2}px`;
}

function displayTitle(value) {
  const shown = value && value !== "Новый диалог" ? value : t("chat.new_dialog");
  UI.chatTitleInput.value = shown;
  UI.chatTitleInput.title = shown;
  UI.chatTitleInput.scrollTop = 0;
  fitTitle();
}

function renderWorkingDir() {
  if (!UI.workDirBtn || !UI.workDirPath) return;
  const chatDir = typeof currentChat?.working_dir === "string" ? currentChat.working_dir.trim() : "";
  const agentDir = typeof currentAgent()?.tool_root === "string" ? currentAgent().tool_root.trim() : "";

  if (chatDir) {
    UI.workDirPath.textContent = formatWorkingDirShort(chatDir);
    UI.workDirBtn.title = t("chat.workdir.chat_tip", { dir: chatDir });
    UI.workDirBtn.classList.add("has-dir");
    UI.workDirBtn.classList.remove("inherited");
    if (UI.clearWorkDirBtn) {
      UI.clearWorkDirBtn.hidden = false;
      UI.clearWorkDirBtn.title = agentDir
        ? t("chat.workdir.clear_to_agent", { dir: agentDir })
        : t("chat.workdir.clear_chat");
    }
  } else if (agentDir) {
    UI.workDirPath.textContent = `${formatWorkingDirShort(agentDir)} ${t("chat.workdir.agent_suffix")}`;
    UI.workDirBtn.title = t("chat.workdir.agent_tip", { dir: agentDir });
    UI.workDirBtn.classList.add("has-dir", "inherited");
    if (UI.clearWorkDirBtn) UI.clearWorkDirBtn.hidden = true;
  } else {
    UI.workDirPath.textContent = t("chat.workdir.none");
    UI.workDirBtn.title = t("chat.workdir.none_tip");
    UI.workDirBtn.classList.remove("has-dir", "inherited");
    if (UI.clearWorkDirBtn) UI.clearWorkDirBtn.hidden = true;
  }
}

async function pickWorkingDir(explicitPath = null) {
  if (busy) return;
  const chat = await ensureCurrentChat();
  const effective =
    (typeof chat?.working_dir === "string" && chat.working_dir.trim()) ||
    (typeof currentAgent()?.tool_root === "string" && currentAgent().tool_root.trim()) ||
    undefined;
  try {
    let selected = explicitPath;
    if (!selected) {
      selected = await open({
        directory: true,
        multiple: false,
        defaultPath: effective,
        title: t("btn.choose_folder"),
      });
    }
    if (!selected || typeof selected !== "string") return;
    const updated = await invoke("set_chat_working_dir", { chatId: chat.id, path: selected });
    currentChat = updated;
    chats = [updated, ...chats.filter((c) => c.id !== updated.id)];
    renderWorkingDir();
    renderChatsList();
    emitTo("hub", "chats-changed", {}).catch(() => {});
  } catch (error) {
    addErrorMessage(String(error));
  }
}

async function clearWorkingDir() {
  if (busy || !currentChat?.id) return;
  try {
    const updated = await invoke("set_chat_working_dir", { chatId: currentChat.id, path: null });
    currentChat = updated;
    chats = [updated, ...chats.filter((c) => c.id !== updated.id)];
    renderWorkingDir();
    renderChatsList();
    emitTo("hub", "chats-changed", {}).catch(() => {});
  } catch (error) {
    addErrorMessage(String(error));
  }
}

function renderCurrentChat() {
  const title = currentChat?.title || t("chat.new_dialog");
  displayTitle(title);
  renderWorkingDir();
  UI.messages.innerHTML = "";
  pendingPermCards.clear();
  const msgs = historyOf(currentChat);
  if (!msgs.length) {
    UI.messages.appendChild(UI.emptyState);
    UI.emptyState.hidden = false;
    updateContextRing();
    return;
  }
  UI.emptyState.hidden = true;
  const emotions = agentEmotions(config, INSTANCE_ID);
  for (const m of msgs) {
    if (m.role === "user") {
      addUserMessage(m.content, { scroll: false, attachments: m.attachments });
    } else if (m.role === "assistant") {
      if (Array.isArray(m.activity) && m.activity.length) {
        const block = createActivityTimeline(m.activity, { live: false });
        UI.messages.appendChild(block.el);
      }
      addAssistantMessage(m.content, emotions, { scroll: false, silent: true });
    }
  }
  updateContextRing();
  scrollToBottom(false);
}

function renderChatsList() {
  if (!UI.chatsList) return;
  UI.chatsList.innerHTML = "";
  if (!chats.length) {
    const empty = document.createElement("div");
    empty.className = "chats-empty";
    empty.textContent = t("chat.dialogs_empty");
    UI.chatsList.appendChild(empty);
    return;
  }
  const locale = getLang() === "ru" ? "ru-RU" : "en-US";
  for (const chat of chats) {
    const row = document.createElement("div");
    row.className = "chat-row" + (currentChat?.id === chat.id ? " active" : "");
    const main = document.createElement("button");
    main.type = "button";
    main.className = "chat-row-main";
    const title = document.createElement("span");
    title.className = "chat-row-title";
    title.textContent = chat.title && chat.title !== "Новый диалог" ? chat.title : t("chat.new_dialog");
    title.title = title.textContent;
    const meta = document.createElement("small");
    const count = Array.isArray(chat.messages) ? chat.messages.length : 0;
    const when = chat.updated_at ? new Date(chat.updated_at).toLocaleString(locale) : "";
    meta.textContent = `${t("dialogs.msgs_short", { n: count })} · ${when}`;
    if (chat.working_dir) {
      const sep = document.createTextNode(" · ");
      const wdSpan = document.createElement("span");
      wdSpan.innerHTML = ICON_FOLDER;
      wdSpan.append(document.createTextNode(formatWorkingDirShort(chat.working_dir)));
      meta.append(sep, wdSpan);
    }
    main.append(title, meta);
    main.addEventListener("click", async () => {
      if (busy) return;
      await selectChat(chat.id);
      toggleChatsPanel(false);
    });
    const del = document.createElement("button");
    del.type = "button";
    del.className = "icon-btn mini";
    del.title = t("btn.delete");
    del.innerHTML = ICON_CLOSE;
    del.addEventListener("click", async (e) => {
      e.stopPropagation();
      if (busy) return;
      try { await invoke("delete_chat", { chatId: chat.id }); } catch {}
      chats = chats.filter((c) => c.id !== chat.id);
      if (currentChat?.id === chat.id) {
        if (chats.length) await selectChat(chats[0].id);
        else { currentChat = null; renderCurrentChat(); }
      }
      renderChatsList();
    });
    row.append(main, del);
    UI.chatsList.appendChild(row);
  }
}

function toggleChatsPanel(force) {
  if (!UI.chatsPanel) return;
  const show = typeof force === "boolean" ? force : UI.chatsPanel.hidden;
  UI.chatsPanel.hidden = !show;
  if (show) renderChatsList();
}

function cleanGeneratedTitle(raw, emotionsList) {
  if (!raw) return "";
  let text = stripEmotionTag(String(raw), emotionsList || []).trim();
  text = text.split("\n")[0].trim();
  text = text
    .replace(/^\s*(?:title|название|заголовок)\s*[:\-—]\s*/i, "")
    .replace(/^[«"“”\s]+|[»"“”\s]+$/g, "")
    .replace(/\s+/g, " ")
    .trim()
    .replace(/\.$/, "")
    .trim();
  return text.split(/\s+/).filter(Boolean).slice(0, 6).join(" ").slice(0, 80);
}

async function suggestChatTitle({ config: cfg, emotions, messages, currentTitle }) {
  const defaultRu = "Новый диалог";
  const defaultEn = "New dialog";
  const hasTitle = Boolean(currentTitle && currentTitle !== defaultRu && currentTitle !== defaultEn);
  const lang = getLang();
  const transcript = messages
    .slice(-4)
    .map((m) => `${m.role === "user" ? "User" : "Assistant"}: ${String(m.content || "").slice(0, 300)}`)
    .join("\n")
    .slice(-2800);

  const prompt = lang === "ru"
    ? `Текущее название этого диалога: «${hasTitle ? currentTitle : ""}».\n\nПереписка:\n${transcript}\n\n` +
      `Если заголовка ещё нет — придумай короткий заголовок (2–5 слов). Если тема не изменилась — ответь ровно: SAME. Если тема сменилась — новый заголовок (2–5 слов). Без кавычек и пояснений.`
    : `Current dialog title: "${hasTitle ? currentTitle : ""}".\n\nRecent messages:\n${transcript}\n\n` +
      `If there is no title yet, return a concise 2-5 word title. If the topic is unchanged, reply with exactly: SAME. If the topic changed, return a new 2-5 word title. Reply ONLY with the title or SAME.`;

  try {
    const result = await invoke("chat_completion", {
      request: {
        title_only: true,
        base_url: cfg.api.base_url,
        api_key: cfg.api.api_key || "",
        model: cfg.api.model,
        messages: [{ role: "user", content: prompt }],
        emotions: (emotions || []).map((i) => i.name),
        system_prompt: lang === "ru"
          ? "Ты следишь за заголовками диалогов. Отвечай только заголовком (2–5 слов) или словом SAME."
          : "You maintain concise dialog titles. Reply only with a 2-5 word title or the single word SAME.",
      },
    });
    const cleaned = cleanGeneratedTitle(result?.content || "", emotions);
    if (!cleaned || /^same\.?$/i.test(cleaned)) return hasTitle ? currentTitle : "";
    if (hasTitle && cleaned.toLowerCase() === String(currentTitle).trim().toLowerCase()) return currentTitle;
    return cleaned;
  } catch {
    return "";
  }
}

async function renameCurrentChat(explicitTitle = null) {
  const chat = currentChat;
  const raw = explicitTitle !== null ? explicitTitle : UI.chatTitleInput.value;
  const title = String(raw || "").trim().replace(/\s+/g, " ").slice(0, 80);
  const original = chat?.title || t("chat.new_dialog");
  if (!chat?.id || busy || !title || title === original) return displayTitle(original);
  setBusy(true);
  try {
    const updated = await invoke("rename_chat", { chatId: chat.id, title });
    chats = chats.map((c) => (c.id === updated.id ? updated : c));
    if (currentChat?.id === updated.id) {
      currentChat = updated;
      displayTitle(updated.title);
    }
    renderChatsList();
    emitTo("hub", "chats-changed", {}).catch(() => {});
  } catch (e) {
    displayTitle(original);
    addErrorMessage(String(e));
  } finally { setBusy(false); }
}

async function refreshTitle() {
  if (busy || !currentChat?.id) return;
  const chat = currentChat;
  const messages = historyOf(chat);
  if (!messages.length) return;
  setBusy(true);
  try {
    const title = await suggestChatTitle({ config, emotions: agentEmotions(config, INSTANCE_ID), messages, currentTitle: "" });
    if (currentChat?.id !== chat.id || !title) return;
    await persistCurrent({ title, titleManuallySet: false });
    displayTitle(title);
    emitTo("hub", "chats-changed", {}).catch(() => {});
  } catch (e) { addErrorMessage(String(e)); }
  finally { setBusy(false); }
}

async function persistCurrent(extra = {}) {
  if (!currentChat?.id) return null;
  const payload = { ...currentChat, ...extra, messages: extra.messages ?? historyOf(currentChat) };
  try {
    const saved = await invoke("save_chat", { chat: payload });
    currentChat = saved;
    chats = [saved, ...chats.filter((c) => c.id !== saved.id)];
    renderChatsList();
    updateContextRing();
    return saved;
  } catch { return null; }
}

// ---------------------------------------------------------------------------
// Clipboard Paste Attachments (Images & Files)
// ---------------------------------------------------------------------------

function renderPastedAttachments() {
  const host = UI.composerAttachments;
  if (!host) return;
  host.replaceChildren();
  if (!pastedItems.length) {
    host.hidden = true;
    return;
  }
  for (const item of pastedItems) {
    const chip = document.createElement("div");
    chip.className = "pasted-chip";
    if (item.kind === "image" && item.dataUrl) {
      const img = document.createElement("img");
      img.className = "pasted-thumb";
      img.src = item.dataUrl;
      img.alt = item.name;
      chip.appendChild(img);
    } else {
      const iconWrap = document.createElement("span");
      iconWrap.innerHTML = ICON_FILE;
      chip.appendChild(iconWrap);
    }
    const name = document.createElement("span");
    name.className = "pasted-name";
    name.textContent = item.name;
    name.title = item.name;

    const rm = document.createElement("button");
    rm.type = "button";
    rm.className = "pasted-remove";
    rm.title = t("chat.paste.remove");
    rm.innerHTML = ICON_CLOSE;
    rm.addEventListener("click", () => {
      pastedItems = pastedItems.filter((p) => p.id !== item.id);
      renderPastedAttachments();
    });

    chip.append(name, rm);
    host.appendChild(chip);
  }
  host.hidden = false;
}

function readBlobAsDataUrl(blob) {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result || ""));
    reader.onerror = () => reject(reader.error || new Error("Read error"));
    reader.readAsDataURL(blob);
  });
}

async function handlePaste(event) {
  const dt = event.clipboardData;
  if (!dt) return;
  const files = [];
  if (dt.items && dt.items.length) {
    for (const item of dt.items) {
      if (item.kind === "file") {
        const f = item.getAsFile();
        if (f) files.push(f);
      }
    }
  } else if (dt.files && dt.files.length) {
    for (const f of dt.files) files.push(f);
  }
  if (!files.length) return;
  event.preventDefault();

  for (const file of files) {
    if (pastedItems.length >= 6) break;
    const mime = (file.type || "").toLowerCase();
    const fallbackName = mime.startsWith("image/")
      ? `image-${pastedItems.length + 1}.${mime.split("/")[1] || "png"}`
      : `file-${pastedItems.length + 1}.txt`;
    const name = (file.name || fallbackName).trim();

    if (mime.startsWith("image/")) {
      if (file.size > 12 * 1024 * 1024) continue;
      try {
        const dataUrl = await readBlobAsDataUrl(file);
        pastedItems.push({ id: ++pasteSeq, kind: "image", name, dataUrl });
      } catch {}
    } else if (file.size <= 128 * 1024) {
      try {
        const content = await file.text();
        pastedItems.push({ id: ++pasteSeq, kind: "file", name, content });
      } catch {}
    }
  }
  renderPastedAttachments();
}

// ---------------------------------------------------------------------------
// Live @mention Syntax Highlighting (Composer + User Bubbles)
// ---------------------------------------------------------------------------

function appendHighlightedText(container, text) {
  const parts = tokenizeAtMentions(text);
  for (const part of parts) {
    if (part.type === "mention") {
      const span = document.createElement("span");
      span.className = "at-mention";
      span.textContent = part.value;
      container.appendChild(span);
    } else {
      container.appendChild(document.createTextNode(part.value));
    }
  }
}

function syncInputHighlight() {
  if (!UI.inputHighlight) return;
  const val = UI.input.value || "";
  UI.inputHighlight.replaceChildren();
  appendHighlightedText(UI.inputHighlight, val);
  if (val.endsWith("\n")) {
    UI.inputHighlight.appendChild(document.createTextNode(" "));
  }
  UI.inputHighlight.scrollTop = UI.input.scrollTop;
}

// ---------------------------------------------------------------------------
// OpenCode-style Activity, Thinking & Line-Numbered Contextual Diff Timeline
// ---------------------------------------------------------------------------

function formatDurationSec(ms) {
  const n = Number(ms) || 0;
  if (n < 1000) return `${Math.max(0, Math.round(n / 100) / 10)}s`;
  return `${(n / 1000).toFixed(1)}s`;
}

function buildDiffCard(diff, fallbackTarget) {
  const card = document.createElement("div");
  card.className = "diff-card";
  card.hidden = true;

  const head = document.createElement("div");
  head.className = "diff-card-head";
  const pathEl = document.createElement("span");
  pathEl.className = "diff-card-path";
  pathEl.textContent = diff.path || fallbackTarget || "";
  head.appendChild(pathEl);

  if (typeof diff.added === "number" || typeof diff.removed === "number") {
    const addSpan = document.createElement("span");
    addSpan.className = "diff-stat-add";
    addSpan.textContent = `+${diff.added ?? 0}`;
    const delSpan = document.createElement("span");
    delSpan.className = "diff-stat-del";
    delSpan.textContent = `-${diff.removed ?? 0}`;
    head.append(addSpan, delSpan);
  }
  card.appendChild(head);

  const linesWrap = document.createElement("div");
  linesWrap.className = "diff-lines";

  if (Array.isArray(diff.lines) && diff.lines.length) {
    for (const row of diff.lines) {
      const lineEl = document.createElement("div");
      const kind = row.kind === "add" || row.kind === "del" ? row.kind : "ctx";
      lineEl.className = `diff-line ${kind}`;

      const num = document.createElement("span");
      num.className = "diff-num";
      num.textContent = row.line ? String(row.line) : "";

      const code = document.createElement("span");
      code.className = "diff-code";
      const prefix = kind === "add" ? "+ " : kind === "del" ? "- " : "  ";
      code.textContent = `${prefix}${row.text ?? ""}`;

      lineEl.append(num, code);
      linesWrap.appendChild(lineEl);
    }
  } else {
    // Fallback for legacy persisted chats without structured lines
    if (diff.old) {
      for (const txt of String(diff.old).split("\n")) {
        const lineEl = document.createElement("div");
        lineEl.className = "diff-line del";
        const num = document.createElement("span"); num.className = "diff-num"; num.textContent = "-";
        const code = document.createElement("span"); code.className = "diff-code"; code.textContent = `- ${txt}`;
        lineEl.append(num, code);
        linesWrap.appendChild(lineEl);
      }
    }
    if (diff.new) {
      for (const txt of String(diff.new).split("\n")) {
        const lineEl = document.createElement("div");
        lineEl.className = "diff-line add";
        const num = document.createElement("span"); num.className = "diff-num"; num.textContent = "+";
        const code = document.createElement("span"); code.className = "diff-code"; code.textContent = `+ ${txt}`;
        lineEl.append(num, code);
        linesWrap.appendChild(lineEl);
      }
    }
  }

  card.appendChild(linesWrap);
  return card;
}

function createActivityTimeline(initialEvents = [], { live = false } = {}) {
  const events = Array.isArray(initialEvents) ? [...initialEvents] : [];
  const itemNodes = new Map();
  const el = document.createElement("div");
  el.className = "activity-group" + (live ? " open" : "");

  const toggle = document.createElement("button");
  toggle.type = "button";
  toggle.className = "activity-toggle";
  const chevron = document.createElement("span");
  chevron.className = "activity-chevron";
  chevron.textContent = "▸";
  const titleEl = document.createElement("span");
  toggle.append(chevron, titleEl);
  toggle.addEventListener("click", () => {
    el.classList.toggle("open");
  });

  const list = document.createElement("div");
  list.className = "activity-items";
  el.append(toggle, list);

  function updateHeader(isLive) {
    const toolEvs = events.filter((e) => e.kind === "tool");
    const labels = [...new Set(toolEvs.map((e) => e.label).filter(Boolean))].slice(0, 4);
    const hasThinking = events.some((e) => e.kind === "thinking");
    if (isLive) {
      const last = events[events.length - 1];
      if (last?.kind === "tool" && last.status === "running") {
        titleEl.textContent = `${last.label} ${last.target || ""}…`.trim();
      } else if (last?.kind === "thinking") {
        titleEl.textContent = t("activity.thinking_live");
      } else {
        titleEl.textContent = t("activity.working");
      }
      return;
    }
    const count = events.length;
    const base = count === 1 ? t("activity.used_one") : t("activity.used_many", { n: count });
    const summaryParts = [];
    if (hasThinking) summaryParts.push("Thinking");
    for (const lbl of labels) summaryParts.push(lbl);
    titleEl.textContent = summaryParts.length ? `${base}: ${summaryParts.join(", ")}` : base;
  }

  function buildItemElement(ev) {
    const item = document.createElement("div");
    const isThinking = ev.kind === "thinking";
    const status = ev.status || "ok";
    item.className = `activity-item ${isThinking ? "is-thinking" : `is-${status}`}`;

    const head = document.createElement("button");
    head.type = "button";
    head.className = "activity-item-head";

    const dot = document.createElement("span");
    dot.className = "activity-dot";
    const label = document.createElement("span");
    label.className = "activity-label";
    const target = document.createElement("span");
    target.className = "activity-target";
    const meta = document.createElement("span");
    meta.className = "activity-meta";

    if (isThinking) {
      label.textContent = `Thought ${formatDurationSec(ev.durationMs)}`;
      target.textContent = String(ev.text || "").split("\n")[0].slice(0, 90);
    } else {
      label.textContent = ev.label || ev.tool || "Tool";
      target.textContent = ev.target || "";
      const parts = [];
      if (ev.summary) parts.push(ev.summary);
      if (ev.durationMs !== undefined && status !== "running") parts.push(formatDurationSec(ev.durationMs));
      meta.textContent = parts.join(" · ");
    }

    head.append(dot, label, target, meta);
    item.appendChild(head);

    const hasStructuredDiff = Boolean(
      !isThinking && ev.diff && (Array.isArray(ev.diff.lines) || ev.diff.old || ev.diff.new)
    );
    if (hasStructuredDiff) {
      const diffCard = buildDiffCard(ev.diff, ev.target);
      head.addEventListener("click", () => {
        diffCard.hidden = !diffCard.hidden;
      });
      item.appendChild(diffCard);
    } else if ((isThinking && ev.text) || ev.output) {
      const body = document.createElement("div");
      body.className = "activity-body";
      body.hidden = true;
      body.textContent = isThinking ? ev.text : ev.output;
      head.addEventListener("click", () => {
        body.hidden = !body.hidden;
      });
      item.appendChild(body);
    }

    return item;
  }

  function pushEvent(ev) {
    if (ev.kind === "tool" && ev.callId && itemNodes.has(ev.callId)) {
      const idx = events.findIndex((e) => e.kind === "tool" && e.callId === ev.callId);
      if (idx >= 0) events[idx] = ev;
      const oldNode = itemNodes.get(ev.callId);
      const nextNode = buildItemElement(ev);
      oldNode.replaceWith(nextNode);
      itemNodes.set(ev.callId, nextNode);
    } else {
      events.push(ev);
      const node = buildItemElement(ev);
      if (ev.kind === "tool" && ev.callId) itemNodes.set(ev.callId, node);
      list.appendChild(node);
    }
    el.hidden = events.length === 0;
    updateHeader(true);
  }

  for (const ev of events) {
    const node = buildItemElement(ev);
    if (ev.kind === "tool" && ev.callId) itemNodes.set(ev.callId, node);
    list.appendChild(node);
  }
  el.hidden = events.length === 0;
  updateHeader(live);

  return {
    el,
    pushEvent,
    finalize(finalEvents) {
      if (Array.isArray(finalEvents) && finalEvents.length && !events.length) {
        for (const ev of finalEvents) pushEvent(ev);
      }
      if (!events.length) {
        el.remove();
        return [];
      }
      el.classList.remove("open");
      updateHeader(false);
      return [...events];
    },
    getEvents: () => [...events],
  };
}

// ---------------------------------------------------------------------------
// Inline Permission Approval Card (disappears cleanly on resolve like OpenCode)
// ---------------------------------------------------------------------------

function renderPermissionCard(req) {
  hideEmpty();
  const card = document.createElement("div");
  card.className = "perm-card";
  card.dataset.requestId = req.requestId;

  const head = document.createElement("div");
  head.className = "perm-card-head";
  head.innerHTML = ICON_SHIELD;
  const title = document.createElement("span");
  title.textContent = t("perm.card.title");
  head.appendChild(title);
  if (req.isExternal) {
    const badge = document.createElement("span");
    badge.className = "perm-card-badge";
    badge.textContent = t("perm.card.external_badge");
    head.appendChild(badge);
  }

  const action = document.createElement("div");
  action.className = "perm-card-action";
  const toolLbl = req.toolLabel || req.tool;
  action.textContent = req.isExternal
    ? `${t("perm.card.external_desc")} · ${toolLbl}`
    : `${toolLbl} — ${t(`tool.${req.tool}.label`)}`;

  const target = document.createElement("div");
  target.className = "perm-card-target";
  target.textContent = req.target || req.tool;

  const meta = document.createElement("div");
  meta.className = "perm-card-meta";
  const metaParts = [];
  if (req.workingDir) metaParts.push(t("perm.card.workdir", { dir: req.workingDir }));
  if (req.dataRecipient) metaParts.push(t("perm.card.recipient", { recipient: req.dataRecipient }));
  meta.textContent = metaParts.join(" · ");

  const actions = document.createElement("div");
  actions.className = "perm-card-actions";

  const denyBtn = document.createElement("button");
  denyBtn.type = "button";
  denyBtn.className = "perm-btn deny";
  denyBtn.textContent = t("perm.card.deny");

  const alwaysBtn = document.createElement("button");
  alwaysBtn.type = "button";
  alwaysBtn.className = "perm-btn always";
  alwaysBtn.textContent = t("perm.card.allow_always");
  const alwaysKeys = Array.isArray(req.alwaysKeys) && req.alwaysKeys.length ? req.alwaysKeys : [req.tool];
  alwaysBtn.title = t("perm.card.always_tip", { keys: alwaysKeys.join(", ") });

  const onceBtn = document.createElement("button");
  onceBtn.type = "button";
  onceBtn.className = "perm-btn once";
  onceBtn.textContent = t("perm.card.allow_once");

  const answer = async (decision) => {
    denyBtn.disabled = alwaysBtn.disabled = onceBtn.disabled = true;
    try {
      await invoke("respond_tool_permission", { requestId: req.requestId, decision });
    } catch {}
    resolvePermissionCard(req.requestId, decision);
  };

  denyBtn.addEventListener("click", () => answer("deny"));
  alwaysBtn.addEventListener("click", () => answer("always"));
  onceBtn.addEventListener("click", () => answer("once"));

  actions.append(denyBtn, alwaysBtn, onceBtn);
  card.append(head, action, target, meta, actions);
  UI.messages.appendChild(card);
  pendingPermCards.set(req.requestId, { card, actions });
  scrollToBottom();
}

function resolvePermissionCard(requestId) {
  const entry = pendingPermCards.get(requestId);
  if (!entry) return;
  pendingPermCards.delete(requestId);
  // Карточка разрешения сразу уходит из ленты чата (как в OpenCode), а сам шаг
  // инструмента и его результат/отказ отображаются в обычной ленте действий.
  entry.card.remove();
}

// ---------------------------------------------------------------------------
// Autocomplete ("/" commands, arguments, and "@" files — full Tab completion)
// ---------------------------------------------------------------------------

function hideAutocomplete() {
  acState = null;
  if (UI.autocompletePopup) {
    UI.autocompletePopup.hidden = true;
    UI.autocompletePopup.replaceChildren();
  }
}

function renderAutocomplete() {
  const host = UI.autocompletePopup;
  if (!host || !acState) return hideAutocomplete();
  host.replaceChildren();
  if (!acState.items.length) {
    const empty = document.createElement("div");
    empty.className = "ac-empty";
    empty.textContent = acState.emptyText || "";
    host.appendChild(empty);
    host.hidden = false;
    return;
  }
  acState.items.forEach((item, idx) => {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "ac-item" + (idx === acState.index ? " active" : "");
    const main = document.createElement("span");
    main.className = "ac-main";
    main.textContent = item.main;
    const right = document.createElement("span");
    right.className = "ac-right";
    if (item.desc) {
      const desc = document.createElement("span");
      desc.className = "ac-desc";
      desc.textContent = item.desc;
      right.appendChild(desc);
    }
    if (idx === acState.index) {
      const tabBadge = document.createElement("span");
      tabBadge.className = "ac-tab-hint";
      tabBadge.textContent = "Tab";
      right.appendChild(tabBadge);
    }
    btn.append(main, right);
    btn.addEventListener("mousedown", (e) => {
      e.preventDefault();
      applyAutocompleteItem(idx, { viaTab: false });
    });
    host.appendChild(btn);
  });
  host.hidden = false;
}

function applyAutocompleteItem(idx, { viaTab = false } = {}) {
  if (!acState || !acState.items[idx]) return;
  const item = acState.items[idx];
  const val = UI.input.value;
  const before = val.slice(0, acState.start);
  const after = val.slice(acState.end);
  const insert = viaTab && item.tabInsert ? item.tabInsert : item.insert;
  UI.input.value = `${before}${insert}${after}`;
  const cursor = before.length + insert.length;
  UI.input.setSelectionRange(cursor, cursor);
  autoResizeInput();
  syncInputHighlight();
  hideAutocomplete();
  if (!viaTab && item.runImmediately) {
    send(UI.input.value);
  } else {
    UI.input.focus();
    updateAutocomplete();
  }
}

const fetchAtFiles = debounce(async (query, start, end, seq) => {
  const hasDir = Boolean(
    (typeof currentChat?.working_dir === "string" && currentChat.working_dir.trim()) ||
    (typeof currentAgent()?.tool_root === "string" && currentAgent().tool_root.trim())
  );
  if (!hasDir) {
    if (seq !== fileSearchSeq) return;
    acState = { mode: "file", start, end, items: [], index: 0, emptyText: t("chat.files.no_workdir") };
    renderAutocomplete();
    return;
  }
  try {
    const files = await invoke("list_working_dir_files", {
      agentId: INSTANCE_ID,
      chatId: currentChat?.id || null,
      query,
      limit: 25,
    });
    if (seq !== fileSearchSeq) return;
    acState = {
      mode: "file",
      start,
      end,
      index: 0,
      emptyText: t("chat.files.empty"),
      items: (Array.isArray(files) ? files : []).map((f) => ({
        main: `@${f}`,
        desc: "",
        insert: `@${f} `,
        tabInsert: `@${f} `,
        runImmediately: false,
      })),
    };
    renderAutocomplete();
  } catch {
    if (seq === fileSearchSeq) hideAutocomplete();
  }
}, 90);

function updateAutocomplete() {
  if (busy) return hideAutocomplete();
  const val = UI.input.value;
  const pos = UI.input.selectionStart ?? val.length;

  const slash = matchSlashAutocomplete(val, pos);
  if (slash) {
    acState = {
      mode: "slash",
      start: slash.start,
      end: slash.end,
      index: 0,
      emptyText: "/help",
      items: slash.items.map((cmd) => ({
        main: cmd.usage,
        desc: cmd.description,
        insert: cmd.usage.includes(" ") ? `/${cmd.name} ` : `/${cmd.name}`,
        tabInsert: cmd.usage.includes(" ") ? `/${cmd.name} ` : `/${cmd.name}`,
        runImmediately: !cmd.usage.includes(" "),
      })),
    };
    renderAutocomplete();
    return;
  }

  const argAc = matchSlashArgAutocomplete(val, pos, {
    models: config?.api?.saved_models || [],
    efforts: config?.api?.supported_efforts || ["low", "medium", "high"],
    toolKeys: TOOLS.map((tool) => tool.id),
  });
  if (argAc) {
    acState = {
      mode: "arg",
      start: argAc.start,
      end: argAc.end,
      index: 0,
      emptyText: "",
      items: argAc.items.map((c) => ({
        main: c.main,
        desc: c.desc,
        insert: c.insert,
        tabInsert: c.insert,
        runImmediately: false,
      })),
    };
    renderAutocomplete();
    return;
  }

  const at = matchAtMention(val, pos);
  if (at) {
    const seq = ++fileSearchSeq;
    acState = { mode: "file", start: at.start, end: at.end, items: [], index: 0, emptyText: t("chat.files.loading") };
    renderAutocomplete();
    fetchAtFiles(at.query, at.start, at.end, seq);
    return;
  }

  hideAutocomplete();
}

// ---------------------------------------------------------------------------
// Slash Command Execution (OpenCode parity)
// ---------------------------------------------------------------------------

function addSystemInfo(markdown) {
  hideEmpty();
  const msg = document.createElement("div");
  msg.className = "msg assistant";
  const bubble = document.createElement("div");
  bubble.className = "bubble";
  bubble.innerHTML = renderMarkdown(markdown);
  msg.appendChild(bubble);
  UI.messages.appendChild(msg);
  scrollToBottom();
}

async function handleSlashCommand(parsed) {
  const { rawName, command, argText, args } = parsed;
  if (!command) {
    addErrorMessage(
      getLang() === "ru"
        ? `Неизвестная команда: /${rawName}. Введите /help для списка команд.`
        : `Unknown command: /${rawName}. Type /help to list available commands.`
    );
    return;
  }

  switch (command.name) {
    case "help":
      addSystemInfo(formatCommandsHelp(getLang()));
      return;

    case "new": {
      const created = await invoke("create_chat", { agentId: INSTANCE_ID });
      chats = [created, ...chats];
      currentChat = created;
      renderCurrentChat();
      renderChatsList();
      toggleChatsPanel(false);
      emitTo("hub", "chats-changed", {}).catch(() => {});
      return;
    }

    case "clear": {
      const chat = await ensureCurrentChat();
      await persistCurrent({ messages: [], lastContextTokens: 0, title: t("chat.new_dialog"), titleManuallySet: false });
      redoStacks.delete(chat.id);
      renderCurrentChat();
      emitTo("hub", "chats-changed", {}).catch(() => {});
      return;
    }

    case "undo": {
      const chat = await ensureCurrentChat();
      const msgs = [...historyOf(chat)];
      if (!msgs.length) {
        addSystemInfo(getLang() === "ru" ? "Нечего отменять." : "Nothing to undo.");
        return;
      }
      const removed = [];
      if (msgs[msgs.length - 1]?.role === "assistant") removed.unshift(msgs.pop());
      if (msgs[msgs.length - 1]?.role === "user") removed.unshift(msgs.pop());
      const stack = redoStacks.get(chat.id) || [];
      stack.push(removed);
      redoStacks.set(chat.id, stack);
      await persistCurrent({ messages: msgs, lastContextTokens: 0 });
      renderCurrentChat();
      emitTo("hub", "chats-changed", {}).catch(() => {});
      return;
    }

    case "redo": {
      const chat = await ensureCurrentChat();
      const stack = redoStacks.get(chat.id) || [];
      if (!stack.length) {
        addSystemInfo(getLang() === "ru" ? "Нечего возвращать." : "Nothing to redo.");
        return;
      }
      const restored = stack.pop();
      const msgs = [...historyOf(chat), ...restored];
      await persistCurrent({ messages: msgs, lastContextTokens: 0 });
      renderCurrentChat();
      emitTo("hub", "chats-changed", {}).catch(() => {});
      return;
    }

    case "compact": {
      const chat = await ensureCurrentChat();
      const msgs = historyOf(chat);
      if (msgs.length < 2) {
        addSystemInfo(getLang() === "ru" ? "История слишком короткая для сжатия." : "Conversation is too short to compact.");
        return;
      }
      setBusy(true);
      const typing = addTyping();
      try {
        config = await invoke("load_config");
        const transcript = msgs
          .map((m) => `${m.role === "user" ? "User" : "Assistant"}: ${m.content}`)
          .join("\n\n")
          .slice(-14000);
        const prompt = getLang() === "ru"
          ? `Кратко и точно суммируй этот диалог (ключевые цели, решения, пути к файлам и оставшиеся шаги), чтобы продолжить работу с меньшим контекстом:\n\n${transcript}`
          : `Summarize this conversation concisely (goals, decisions, file paths, and open tasks) so work can continue with compact context:\n\n${transcript}`;
        const res = await invoke("chat_completion", {
          request: {
            title_only: true,
            base_url: config.api.base_url,
            api_key: config.api.api_key || "",
            model: config.api.model,
            messages: [{ role: "user", content: prompt }],
            system_prompt: "You create concise factual conversation summaries.",
          },
        });
        const summary = (res?.content || "").trim();
        typing.remove();
        if (!summary) throw Error("Empty summary");
        const header = getLang() === "ru" ? "**[Сжатое резюме диалога]**\n\n" : "**[Compacted conversation summary]**\n\n";
        await persistCurrent({ messages: [{ role: "assistant", content: header + summary }], lastContextTokens: 0 });
        renderCurrentChat();
        emitTo("hub", "chats-changed", {}).catch(() => {});
      } catch (e) {
        typing.remove();
        addErrorMessage(String(e));
      } finally {
        setBusy(false);
      }
      return;
    }

    case "model": {
      config = await invoke("load_config");
      const saved = Array.isArray(config?.api?.saved_models) ? config.api.saved_models : [];
      if (!argText) {
        const list = saved.map((m) => `- \`${m}\`${m === config.api.model ? " **(active)**" : ""}`).join("\n");
        addSystemInfo(`**Model:** \`${config.api.model}\`\n\n${list}\n\nUse \`/model <name>\` to switch.`);
        return;
      }
      const next = { ...config, api: { ...config.api, model: argText } };
      if (!saved.includes(argText)) next.api.saved_models = [argText, ...saved];
      config = await invoke("save_config", { config: next });
      renderModel();
      emitTo("hub", "config-changed", {}).catch(() => {});
      addSystemInfo(getLang() === "ru" ? `Модель переключена на \`${argText}\`.` : `Switched model to \`${argText}\`.`);
      return;
    }

    case "effort": {
      config = await invoke("load_config");
      const current = config?.api?.reasoning_effort || "off";
      const supported = Array.isArray(config?.api?.supported_efforts) ? config.api.supported_efforts : ["low", "medium", "high"];
      if (!argText) {
        addSystemInfo(
          `**Reasoning effort:** \`${current}\`\n` +
          `**Available:** \`off\`, ${supported.map((v) => `\`${v}\``).join(", ")}\n\n` +
          `Use \`/effort <level>\`, \`/effort off\`, or \`/effort probe\` to auto-detect supported values.`
        );
        return;
      }
      if (argText.toLowerCase() === "probe") {
        setBusy(true);
        const typing = addTyping();
        try {
          const found = await invoke("probe_model_efforts", {
            baseUrl: config.api.base_url,
            apiKey: config.api.api_key || "",
            model: config.api.model,
            candidates: null,
          });
          typing.remove();
          if (Array.isArray(found) && found.length) {
            const next = { ...config, api: { ...config.api, supported_efforts: found } };
            config = await invoke("save_config", { config: next });
            emitTo("hub", "config-changed", {}).catch(() => {});
            addSystemInfo(t("toast.probed_ok", { list: found.map((v) => `\`${v}\``).join(", ") }));
          } else {
            addSystemInfo(t("toast.probed_none"));
          }
        } catch (e) {
          typing.remove();
          addErrorMessage(String(e));
        } finally {
          setBusy(false);
        }
        return;
      }
      const nextEffort = argText.toLowerCase() === "none" ? "off" : argText;
      const nextList = nextEffort !== "off" && !supported.includes(nextEffort) ? [...supported, nextEffort] : supported;
      config = await invoke("save_config", {
        config: { ...config, api: { ...config.api, reasoning_effort: nextEffort, supported_efforts: nextList } },
      });
      renderModel();
      emitTo("hub", "config-changed", {}).catch(() => {});
      addSystemInfo(`**Reasoning effort:** \`${nextEffort}\``);
      return;
    }

    case "workdir": {
      if (!argText) {
        await pickWorkingDir();
      } else if (argText.toLowerCase() === "clear" || argText.toLowerCase() === "reset") {
        await clearWorkingDir();
      } else {
        await pickWorkingDir(argText);
      }
      return;
    }

    case "permissions": {
      config = await invoke("load_config");
      const agent = currentAgent();
      if (!agent) return;
      if (args.length >= 2) {
        const [toolKey, permVal] = args;
        try {
          await invoke("set_tool_permission", { agentId: agent.id, tool: toolKey, permission: permVal.toLowerCase() });
          config = await invoke("load_config");
          addSystemInfo(`\`${toolKey}\` → **${permVal.toLowerCase()}**`);
        } catch (e) {
          addErrorMessage(String(e));
        }
        return;
      }
      const perms = normalizeToolPermissions(agent.tool_permissions);
      const wd = currentChat?.working_dir || agent.tool_root || t("tools.root.none");
      const rows = TOOLS.map((tool) => `- \`${tool.id}\`: **${perms[tool.id]}**`).join("\n");
      addSystemInfo(`**Working directory:** \`${wd}\`\n\n${rows}\n\nUse \`/permissions <key> deny|ask|allow\`.`);
      return;
    }

    case "plan": {
      const chat = currentChat?.id ? await invoke("get_chat", { chatId: currentChat.id }).catch(() => currentChat) : null;
      const plan = Array.isArray(chat?.plan) ? chat.plan : [];
      if (!plan.length) {
        addSystemInfo(getLang() === "ru" ? "План задач пуст." : "Task plan is empty.");
        return;
      }
      const markers = { pending: "[ ]", in_progress: "[~]", done: "[x]" };
      const lines = plan.map((item, i) => `${i + 1}. \`${markers[item.status] || "[ ]"}\` ${item.text}`).join("\n");
      addSystemInfo(`**Plan:**\n${lines}`);
      return;
    }

    case "sessions":
      toggleChatsPanel();
      return;

    case "rename":
      if (!argText) {
        UI.chatTitleInput.focus();
        UI.chatTitleInput.select();
      } else {
        await renameCurrentChat(argText);
      }
      return;

    case "export": {
      const msgs = historyOf(currentChat);
      if (!msgs.length) {
        addSystemInfo(getLang() === "ru" ? "Диалог пуст." : "Dialog is empty.");
        return;
      }
      const md = `# ${currentChat?.title || t("chat.new_dialog")}\n\n` +
        msgs.map((m) => `## ${m.role === "user" ? "User" : agentName(config, INSTANCE_ID)}\n\n${m.content}`).join("\n\n");
      try {
        await invoke("copy_text_to_clipboard", { text: md });
        addSystemInfo(getLang() === "ru" ? "Переписка скопирована в буфер обмена (Markdown)." : "Conversation copied to clipboard as Markdown.");
      } catch (e) {
        addErrorMessage(String(e));
      }
      return;
    }

    case "status": {
      config = await invoke("load_config");
      const agent = currentAgent();
      const wd = currentChat?.working_dir || agent?.tool_root || t("tools.root.none");
      const effort = config?.api?.reasoning_effort || "off";
      const s = config?.session || {};
      const used = computeUsedContextTokens();
      const maxCtx = getContextWindow();
      addSystemInfo(
        `**Model:** \`${config?.api?.model || "—"}\` · **Effort:** \`${effort}\`\n` +
        `**Context:** ${formatCompactTokens(used)} / ${formatCompactTokens(maxCtx)}\n` +
        `**Working directory:** \`${wd}\`\n` +
        `**Dialog:** ${formatTokens(currentChat?.inputTokens || 0)} in / ${formatTokens(currentChat?.outputTokens || 0)} out · ${formatCost(currentChat?.cost || 0)}\n` +
        `**Session:** ${formatTokens(s.input_tokens || 0)} in / ${formatTokens(s.output_tokens || 0)} out · ${formatCost(s.cost || 0)}`
      );
      return;
    }

    case "stop":
      invoke("cancel_chat_run", { agentId: INSTANCE_ID, chatId: currentChat?.id || null }).catch(() => {});
      return;

    case "lang": {
      if (!argText) {
        addSystemInfo(`**Language:** \`${getLang()}\` (use \`/lang en\` or \`/lang ru\`)`);
        return;
      }
      const saved = await invoke("set_language", { language: argText });
      if (config) config.language = saved;
      applyLanguage();
      addSystemInfo(t("toast.lang_changed"));
      return;
    }

    case "hub":
      invoke("show_hub").catch(() => {});
      return;
  }
}

// ---------------------------------------------------------------------------
// Events & Rendering
// ---------------------------------------------------------------------------

function bindEvents() {
  UI.sendBtn.addEventListener("click", () => {
    if (busy) {
      invoke("cancel_chat_run", { agentId: INSTANCE_ID, chatId: currentChat?.id || null }).catch(() => {});
      return;
    }
    send(UI.input.value);
  });

  UI.input.addEventListener("keydown", (event) => {
    if (acState && !UI.autocompletePopup.hidden && acState.items.length) {
      if (event.key === "ArrowDown") {
        event.preventDefault();
        acState.index = (acState.index + 1) % acState.items.length;
        renderAutocomplete();
        return;
      }
      if (event.key === "ArrowUp") {
        event.preventDefault();
        acState.index = (acState.index - 1 + acState.items.length) % acState.items.length;
        renderAutocomplete();
        return;
      }
      if (event.key === "Tab") {
        event.preventDefault();
        applyAutocompleteItem(acState.index, { viaTab: true });
        return;
      }
      if (event.key === "Enter" && !event.shiftKey) {
        event.preventDefault();
        applyAutocompleteItem(acState.index, { viaTab: false });
        return;
      }
      if (event.key === "Escape") {
        event.preventDefault();
        hideAutocomplete();
        return;
      }
    }
    if (event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      send(UI.input.value);
    }
  });
  UI.input.addEventListener("input", () => {
    autoResizeInput();
    syncInputHighlight();
    updateAutocomplete();
  });
  UI.input.addEventListener("scroll", () => {
    if (UI.inputHighlight) UI.inputHighlight.scrollTop = UI.input.scrollTop;
  });
  UI.input.addEventListener("click", updateAutocomplete);
  UI.input.addEventListener("paste", handlePaste);

  UI.closeChatBtn.addEventListener("click", () => { invoke("hide_chat", { instanceId: INSTANCE_ID }).catch(() => {}); });
  UI.hubBtn.addEventListener("click", () => { invoke("show_hub").catch(() => {}); });
  UI.modelPill?.addEventListener("click", () => { invoke("show_hub").catch(() => {}); });
  UI.effortPill?.addEventListener("click", () => {
    UI.input.value = "/effort ";
    UI.input.focus();
    autoResizeInput();
    syncInputHighlight();
    updateAutocomplete();
  });

  UI.newChatBtn.addEventListener("click", async () => {
    if (busy) return;
    try {
      const created = await invoke("create_chat", { agentId: INSTANCE_ID });
      chats = [created, ...chats];
      currentChat = created;
      renderCurrentChat();
      renderChatsList();
    } catch {}
    toggleChatsPanel(false);
    UI.input.focus();
  });

  UI.chatsBtn?.addEventListener("click", () => toggleChatsPanel());
  UI.closeChatsBtn?.addEventListener("click", () => toggleChatsPanel(false));
  UI.renameBtn.addEventListener("mousedown", (e) => e.preventDefault());
  UI.renameBtn.addEventListener("click", () => {
    if (document.activeElement === UI.chatTitleInput) UI.chatTitleInput.blur();
    else { UI.chatTitleInput.focus(); UI.chatTitleInput.select(); }
  });
  UI.autoTitleBtn.addEventListener("click", refreshTitle);
  UI.workDirBtn?.addEventListener("click", () => pickWorkingDir());
  UI.clearWorkDirBtn?.addEventListener("click", clearWorkingDir);
  UI.chatTitleInput.addEventListener("input", fitTitle);
  UI.chatTitleInput.addEventListener("keydown", (e) => {
    if (e.isComposing) return;
    if (e.key === "Escape") displayTitle(currentChat?.title || t("chat.new_dialog"));
    if (e.key === "Enter" || e.key === "Escape") { e.preventDefault(); e.stopPropagation(); UI.chatTitleInput.blur(); }
  });
  UI.chatTitleInput?.addEventListener("blur", () => renameCurrentChat());

  window.addEventListener("keydown", (event) => {
    if (event.key === "Escape") {
      if (acState) hideAutocomplete();
      else if (UI.chatsPanel && !UI.chatsPanel.hidden) toggleChatsPanel(false);
      else if (busy) invoke("cancel_chat_run", { agentId: INSTANCE_ID, chatId: currentChat?.id || null }).catch(() => {});
      else invoke("hide_chat", { instanceId: INSTANCE_ID }).catch(() => {});
    }
  });
}

function autoResizeInput() {
  UI.input.style.height = "auto";
  UI.input.style.height = `${Math.min(110, UI.input.scrollHeight)}px`;
}

function scrollToBottom(smooth = true) {
  UI.messages.scrollTop = UI.messages.scrollHeight;
  if (smooth) UI.messages.scrollTo({ top: UI.messages.scrollHeight, behavior: "smooth" });
}

function hideEmpty() {
  if (UI.emptyState.parentElement === UI.messages) UI.emptyState.hidden = true;
}

function addUserMessage(text, opts = {}) {
  hideEmpty();
  const msg = document.createElement("div");
  msg.className = "msg user";
  if (Array.isArray(opts.images) && opts.images.length) {
    const imgWrap = document.createElement("div");
    imgWrap.className = "msg-images";
    for (const url of opts.images) {
      const img = document.createElement("img");
      img.className = "msg-thumb";
      img.src = url;
      img.alt = "attachment";
      imgWrap.appendChild(img);
    }
    msg.appendChild(imgWrap);
  }
  if (Array.isArray(opts.attachments) && opts.attachments.length) {
    const chips = document.createElement("div");
    chips.className = "msg-attachments";
    for (const file of opts.attachments) {
      const chip = document.createElement("span");
      chip.className = "attach-chip";
      chip.textContent = file.startsWith("@") ? file : `@${file}`;
      chips.appendChild(chip);
    }
    msg.appendChild(chips);
  }
  if (text) {
    const bubble = document.createElement("div");
    bubble.className = "bubble";
    appendHighlightedText(bubble, text);
    msg.appendChild(bubble);
  }
  UI.messages.appendChild(msg);
  if (opts.scroll !== false) scrollToBottom();
  return msg;
}

function addAssistantMessage(cleanText, _emotions, opts = {}) {
  hideEmpty();
  const msg = document.createElement("div");
  msg.className = "msg assistant";
  const bubble = document.createElement("div");
  bubble.className = "bubble";
  bubble.innerHTML = renderMarkdown(cleanText);
  msg.appendChild(bubble);
  UI.messages.appendChild(msg);
  if (opts.scroll !== false) scrollToBottom();
  return msg;
}

function addTyping() {
  hideEmpty();
  const msg = document.createElement("div");
  msg.className = "msg assistant";
  const bubble = document.createElement("div");
  bubble.className = "bubble";
  bubble.innerHTML = '<span class="typing"><i></i><i></i><i></i></span>';
  msg.appendChild(bubble);
  UI.messages.appendChild(msg);
  scrollToBottom();
  return msg;
}

function addErrorMessage(text) {
  hideEmpty();
  const msg = document.createElement("div");
  msg.className = "msg error";
  const bubble = document.createElement("div");
  bubble.className = "bubble";
  bubble.textContent = text;
  msg.appendChild(bubble);
  UI.messages.appendChild(msg);
  scrollToBottom();
}

function renderMarkdown(text) {
  const raw = marked.parse(text || "");
  const clean = DOMPurify.sanitize(raw, { USE_PROFILES: { html: true }, ADD_ATTR: ["target", "rel"] });
  const wrapper = document.createElement("div");
  wrapper.innerHTML = clean;
  wrapper.querySelectorAll("pre code").forEach((block) => { try { hljs.highlightElement(block); } catch {} });
  wrapper.querySelectorAll("a[href]").forEach((link) => {
    link.addEventListener("click", (event) => {
      event.preventDefault();
      const href = link.getAttribute("href");
      if (href && /^https?:/i.test(href)) openUrl(href).catch(() => {});
    });
  });
  return wrapper.innerHTML;
}

function setBusy(value) {
  busy = value;
  UI.chatTitleInput.readOnly = value;
  UI.autoTitleBtn.disabled = UI.renameBtn.disabled = UI.newChatBtn.disabled = value;
  if (UI.workDirBtn) UI.workDirBtn.disabled = value;
  if (UI.clearWorkDirBtn) UI.clearWorkDirBtn.disabled = value;
  UI.sendBtn.classList.toggle("is-stop", value);
  UI.sendBtn.title = value ? t("chat.btn.stop") : t("chat.btn.send");
  UI.sendBtn.disabled = false;
  UI.input.disabled = value;
  if (value) hideAutocomplete();
}

async function send(text) {
  const trimmed = (text || "").trim();
  const pendingPasted = [...pastedItems];
  if ((!trimmed && !pendingPasted.length) || busy) return;
  hideAutocomplete();

  // Handle OpenCode slash commands first (only when no pasted files)
  if (!pendingPasted.length) {
    const slash = parseSlashInput(trimmed);
    if (slash) {
      UI.input.value = "";
      autoResizeInput();
      syncInputHighlight();
      await handleSlashCommand(slash);
      UI.input.focus();
      return;
    }
  }

  setBusy(true);
  const chat = await ensureCurrentChat();
  redoStacks.delete(chat.id);
  pastedItems = [];
  renderPastedAttachments();

  // Resolve "@file" attachments strictly inside the working directory
  const mentioned = extractAtMentions(trimmed);
  let attachedFiles = [];
  let textForModel = trimmed || (pendingPasted.some((p) => p.kind === "image") ? "See attached image." : "See attached file.");
  if (mentioned.length) {
    try {
      const resolved = await invoke("resolve_attached_files", {
        agentId: INSTANCE_ID,
        chatId: chat.id,
        paths: mentioned,
      });
      const valid = (Array.isArray(resolved) ? resolved : []).filter((f) => !f.error && typeof f.content === "string");
      if (valid.length) {
        attachedFiles = valid.map((f) => f.path);
        const blocks = valid
          .map((f) => `\n\n--- Attached file: ${f.path}${f.truncated ? " (truncated)" : ""} ---\n\`\`\`\n${f.content}\n\`\`\``)
          .join("");
        textForModel = `${textForModel}${blocks}`;
      }
    } catch {}
  }

  // Append clipboard-pasted text files & prepare multimodal parts for pasted images
  const pastedImages = [];
  for (const item of pendingPasted) {
    if (item.kind === "file" && typeof item.content === "string") {
      attachedFiles.push(item.name);
      textForModel += `\n\n--- Pasted file: ${item.name} ---\n\`\`\`\n${item.content}\n\`\`\``;
    } else if (item.kind === "image" && item.dataUrl) {
      attachedFiles.push(item.name);
      pastedImages.push(item.dataUrl);
    }
  }

  const payloadUserContent = pastedImages.length
    ? [
        { type: "text", text: textForModel },
        ...pastedImages.map((url) => ({ type: "image_url", image_url: { url } })),
      ]
    : textForModel;

  addUserMessage(trimmed, { attachments: attachedFiles, images: pastedImages });
  UI.input.value = "";
  autoResizeInput();
  syncInputHighlight();

  liveActivity = createActivityTimeline([], { live: true });
  UI.messages.appendChild(liveActivity.el);
  const typing = addTyping();

  emitTo(OVERLAY_LABEL, "emotion-changed", { emotion: "thinking", autoResetMs: 0 }).catch(() => {});

  try {
    config = await invoke("load_config");
    const agent = currentAgent();
    const emotions = agentEmotions(config, INSTANCE_ID);
    const maxCtx = getContextWindow();
    const prior = historyOf(chat).filter((m) => ["user", "assistant"].includes(m.role));
    const apiMessages = trimHistoryToContext(
      [
        ...prior.map((m) => ({ role: m.role, content: m.content })),
        { role: "user", content: payloadUserContent },
      ],
      maxCtx
    );

    const basePrompt = agent?.system_prompt ?? config.persona.system_prompt ?? "";
    const titleSystemNote = getLang() === "ru"
      ? "\n\n[СИСТЕМА] Заголовок этого диалога обновляется автоматически интерфейсом при смене темы. Не говори пользователю переименовывать чат вручную."
      : "\n\n[SYSTEM] The dialog title is updated automatically by the UI when the topic changes. Never tell the user to rename the chat manually.";

    const result = await invoke("chat_completion", {
      request: {
        agent_id: INSTANCE_ID,
        chat_id: chat.id,
        base_url: config.api.base_url,
        api_key: config.api.api_key || "",
        model: config.api.model,
        reasoning_effort: config.api.reasoning_effort || "off",
        messages: apiMessages,
        emotions: emotions.map((i) => i.name),
        system_prompt: basePrompt + titleSystemNote,
      },
    });

    const parsed = parseEmotionTag(result?.content || "", emotions);
    const clean = stripEmotionTag(parsed.text, emotions) || (getLang() === "ru" ? "(Модель вернула пустой ответ)" : "(Model returned an empty reply)");

    const savedActivity = liveActivity ? liveActivity.finalize(result?.toolEvents || []) : [];
    liveActivity = null;

    const storedUserText = trimmed || (pastedImages.length ? "[Image attached]" : "[File attached]");
    const userMsg = attachedFiles.length
      ? { role: "user", content: storedUserText, attachments: attachedFiles }
      : { role: "user", content: storedUserText };
    const assistantMsg = savedActivity.length
      ? { role: "assistant", content: clean, activity: savedActivity }
      : { role: "assistant", content: clean };
    const updatedMessages = [...prior, userMsg, assistantMsg];
    const lastCtxTokens = (Number(result?.inputTokens) || 0) + (Number(result?.outputTokens) || 0);
    currentChat = { ...(currentChat || chat), messages: updatedMessages, lastContextTokens: lastCtxTokens };

    let nextTitle = currentChat.title;
    const isDefaultTitle = !nextTitle || nextTitle === "Новый диалог" || nextTitle === "New dialog";
    const userNamed = currentChat.titleManuallySet && !isDefaultTitle;
    if (!userNamed) {
      const suggested = await suggestChatTitle({
        config,
        emotions,
        messages: updatedMessages,
        currentTitle: nextTitle,
      });
      const fallback = !isDefaultTitle ? nextTitle : storedUserText.split(/\s+/).slice(0, 5).join(" ").slice(0, 80);
      nextTitle = suggested || fallback;
      currentChat.titleManuallySet = false;
      if (nextTitle && nextTitle !== currentChat.title) {
        currentChat.title = nextTitle;
        displayTitle(nextTitle);
      }
    }

    typing.remove();
    emitTo(OVERLAY_LABEL, "emotion-changed", { emotion: parsed.emotion || "idle", autoResetMs: 2000 }).catch(() => {});
    addAssistantMessage(clean, emotions);

    const session = await invoke("add_session_usage", {
      inputTokens: Number(result?.inputTokens) || 0,
      outputTokens: Number(result?.outputTokens) || 0,
    });
    updateSession(session || {});
    emitTo("hub", "usage-updated", session).catch(() => {});

    const inTok = Number(currentChat.inputTokens || 0) + (Number(result?.inputTokens) || 0);
    const outTok = Number(currentChat.outputTokens || 0) + (Number(result?.outputTokens) || 0);
    const addedCost = ((Number(result?.inputTokens) || 0) / 1e6) * (Number(config.api.input_price_per_1m) || 0)
      + ((Number(result?.outputTokens) || 0) / 1e6) * (Number(config.api.output_price_per_1m) || 0);
    await persistCurrent({
      messages: updatedMessages,
      title: nextTitle,
      inputTokens: inTok,
      outputTokens: outTok,
      lastContextTokens: lastCtxTokens,
      cost: Number(currentChat.cost || 0) + addedCost,
    });
    emitTo("hub", "chats-changed", {}).catch(() => {});
    renderChatsList();
  } catch (error) {
    typing.remove();
    if (liveActivity) {
      liveActivity.finalize();
      liveActivity = null;
    }
    addErrorMessage(String(error));
    emitTo(OVERLAY_LABEL, "emotion-changed", { emotion: "angry", autoResetMs: 2000 }).catch(() => {});
    try {
      const prior = historyOf(currentChat);
      const storedUserText = trimmed || (pastedImages.length ? "[Image attached]" : "[File attached]");
      const userMsg = attachedFiles.length
        ? { role: "user", content: storedUserText, attachments: attachedFiles }
        : { role: "user", content: storedUserText };
      await persistCurrent({ messages: [...prior, userMsg] });
    } catch {}
  } finally {
    setBusy(false);
    UI.input.focus();
  }
}

init();
