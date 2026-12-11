import { invoke } from "@tauri-apps/api/core";
import { emitTo, listen } from "@tauri-apps/api/event";
import { openUrl } from "@tauri-apps/plugin-opener";
import { marked } from "marked";
import DOMPurify from "dompurify";
import hljs from "highlight.js/lib/common";
import "highlight.js/styles/github-dark.min.css";

import {
  agentEmotions,
  agentName,
  applyAppearance,
  clamp,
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

const UI = {
  messages: $("messages"),
  emptyState: $("emptyState"),
  emptyText: $("emptyText"),
  input: $("input"),
  sendBtn: $("sendBtn"),
  agentName: $("agentName"),
  agentDot: $("agentDot"),
  modelPill: $("modelPill"),
  sessionMini: $("sessionMini"),
  newChatBtn: $("newChatBtn"),
  chatsBtn: $("chatsBtn"),
  chatsPanel: $("chatsPanel"),
  chatsList: $("chatsList"),
  closeChatsBtn: $("closeChatsBtn"),
  chatTitleInput: $("chatTitleInput"),
  renameBtn: $("renameBtn"),
  hubBtn: $("hubBtn"),
  closeChatBtn: $("closeChatBtn"),
  offerCard: $("offerCard"),
  offerText: $("offerText"),
  offerExplain: $("offerExplain"),
  offerTranslate: $("offerTranslate"),
  offerDismiss: $("offerDismiss"),
};

let config = null;
let chats = [];
let currentChat = null;
let busy = false;
let offerText = "";

marked.setOptions({ gfm: true, breaks: true });

async function init() {
  try { config = await invoke("load_config"); } catch { config = null; }
  applyAppearance(config?.appearance);
  renderAgent();
  renderModel();
  updateSession(config?.session || {});
  bindEvents();
  await loadChats();
  await openLastOrNewChat();

  await listen("clipboard-offer", (event) => {
    const text = event.payload?.text;
    if (typeof text === "string" && text.trim()) {
      showOffer(text);
      invoke("take_pending_clipboard", { instanceId: INSTANCE_ID }).catch(() => {});
    }
  });

  await listen("usage-updated", (event) => updateSession(event.payload || {}));

  await listen("config-changed", async () => {
    try {
      config = await invoke("load_config");
      applyAppearance(config?.appearance);
      renderAgent();
      renderModel();
    } catch {}
  });

  await listen("chats-changed", async () => {
    await loadChats();
    renderChatsList();
  });

  try {
    const pending = await invoke("take_pending_clipboard", { instanceId: INSTANCE_ID });
    if (typeof pending === "string" && pending.trim()) showOffer(pending);
  } catch {}
}

function renderAgent() {
  const name = agentName(config, INSTANCE_ID);
  if (UI.agentName) UI.agentName.textContent = name;
  const a = normalizeAppearance(config?.appearance);
  if (UI.agentDot) UI.agentDot.style.background = a.accent;
  if (UI.emptyText) UI.emptyText.textContent = `Привет! Я ${name}. Спросите что-нибудь — агент отреагирует эмоцией.`;
}

function renderModel() {
  const model = config?.api?.model || "модель не выбрана";
  if (UI.modelPill) { UI.modelPill.textContent = model; UI.modelPill.title = "Сменить модель можно в Хабе настроек"; }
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
    if (target) { chats.unshift(target); }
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

function renderCurrentChat() {
  const title = currentChat?.title || "Новый диалог";
  if (UI.chatTitleInput) UI.chatTitleInput.value = title;
  UI.messages.innerHTML = "";
  const msgs = historyOf(currentChat);
  if (!msgs.length) {
    UI.messages.appendChild(UI.emptyState);
    UI.emptyState.hidden = false;
    return;
  }
  UI.emptyState.hidden = true;
  const emotions = agentEmotions(config, INSTANCE_ID);
  for (const m of msgs) {
    if (m.role === "user") addUserMessage(m.content, { scroll: false });
    else if (m.role === "assistant") addAssistantMessage(m.content, emotions, { scroll: false, silent: true });
  }
  scrollToBottom(false);
}

function renderChatsList() {
  if (!UI.chatsList) return;
  UI.chatsList.innerHTML = "";
  if (!chats.length) {
    const empty = document.createElement("div");
    empty.className = "chats-empty";
    empty.textContent = "Диалогов пока нет. Нажмите «+», чтобы начать.";
    UI.chatsList.appendChild(empty);
    return;
  }
  for (const chat of chats) {
    const row = document.createElement("div");
    row.className = "chat-row" + (currentChat?.id === chat.id ? " active" : "");
    const main = document.createElement("button");
    main.type = "button";
    main.className = "chat-row-main";
    const title = document.createElement("span");
    title.className = "chat-row-title";
    title.textContent = chat.title || "Новый диалог";
    const meta = document.createElement("small");
    const count = Array.isArray(chat.messages) ? chat.messages.length : 0;
    const when = chat.updated_at ? new Date(chat.updated_at).toLocaleString("ru-RU") : "";
    meta.textContent = `${count} сообщ. · ${when}`;
    main.append(title, meta);
    main.addEventListener("click", async () => {
      await selectChat(chat.id);
      toggleChatsPanel(false);
    });
    const del = document.createElement("button");
    del.type = "button";
    del.className = "icon-btn mini";
    del.title = "Удалить диалог";
    del.textContent = "✕";
    del.addEventListener("click", async (e) => {
      e.stopPropagation();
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

function cleanGeneratedTitle(raw) {
  if (!raw) return "";
  let t = String(raw)
    .replace(/^\s*(?:title|название)\s*[:\-]\s*/i, "")
    .replace(/["«»]/g, " ")
    .replace(/\s+/g, " ")
    .trim();
  // Отрезаем возможный тег эмоции и хвост после него.
  t = t.replace(/^\[[^\]]+\]\s*/, "").trim();
  // Берём только первую содержательную строку.
  t = t.split("\n")[0].trim().replace(/\.$/, "").trim();
  const words = t.split(/\s+/).filter(Boolean).slice(0, 6);
  t = words.join(" ");
  return t.slice(0, 80);
}

/**
 * Просит модель придумать короткое название диалога (2–5 слов) по переписке.
 * Вызывается после каждого обмена, но запрос уходит только если названия ещё нет
 * или тема диалога заметно сменилась (последнее сообщение пользователя сильно
 * отличается от начала и прошло >= 2 обменов с момента последнего заголовка).
 */
async function suggestChatTitle({ config: cfg, agent, emotions, messages, currentTitle, userText }) {
  const exchangeCount = messages.filter((m) => m.role === "user").length;
  const hasTitle = Boolean(currentTitle && currentTitle !== "Новый диалог");
  // После первого обмена название обязательно генерируем. Дальше — только при смене темы:
  // проверяем каждые 4 обмена или когда тема последнего сообщения не пересекается с заголовком.
  const shouldRegenerate =
    !hasTitle ||
    exchangeCount >= 4 && exchangeCount % 4 === 0 ||
    (exchangeCount >= 3 && topicLikelyChanged(currentTitle, userText));
  if (!shouldRegenerate) return currentTitle || "";

  const transcript = messages
    .slice(-8)
    .map((m) => `${m.role === "user" ? "Пользователь" : "Ассистент"}: ${String(m.content || "").slice(0, 300)}`)
    .join("\n")
    .slice(0, 2400);

  try {
    const result = await invoke("chat_completion", {
      request: {
        base_url: cfg.api.base_url,
        api_key: cfg.api.api_key || "",
        model: cfg.api.model,
        messages: [
          {
            role: "user",
            content:
              `Придумай короткое название этого диалога в 2–5 слов, отражающее его главную тему. ` +
              `Ответь ТОЛЬКО названием, без кавычек, без точки в конце и без пояснений.\n\n${transcript}`,
          },
        ],
        emotions: (emotions || []).map((i) => i.name),
        system_prompt:
          "Ты помогаешь придумывать заголовки диалогов. Отвечай только названием: 2–5 слов, по-русски, без кавычек и пояснений.",
        grumpy_mode: Boolean(agent?.grumpy_mode ?? cfg.persona?.grumpy_mode),
      },
    });
    const named = cleanGeneratedTitle(result?.content || "");
    return named || currentTitle || "";
  } catch {
    return currentTitle || "";
  }
}

function topicLikelyChanged(title, userText) {
  if (!title || !userText) return false;
  const stop = new Set(["как", "что", "это", "для", "про", "нем", "она", "он", "они", "быть", "или", "привет", "помощь", "расскажи", "напиши", "объясни"]);
  const titleWords = new Set(title.toLowerCase().split(/[^a-zа-яё0-9]+/i).filter((w) => w.length > 3 && !stop.has(w)));
  if (!titleWords.size) return false;
  const userWords = userText.toLowerCase().split(/[^a-zа-яё0-9]+/i).filter((w) => w.length > 3);
  const overlap = userWords.some((w) => titleWords.has(w) || [...titleWords].some((tw) => tw.startsWith(w.slice(0, 4)) || w.startsWith(tw.slice(0, 4))));
  return !overlap;
}

async function renameCurrentChat() {
  if (!currentChat?.id) return;
  const title = (UI.chatTitleInput?.value || "").trim().replace(/\s+/g, " ").slice(0, 80);
  if (!title) { UI.chatTitleInput.value = currentChat.title || "Новый диалог"; return; }
  try {
    const updated = await invoke("rename_chat", { chatId: currentChat.id, title });
    currentChat = { ...updated, titleManuallySet: true };
    if (UI.chatTitleInput) UI.chatTitleInput.value = currentChat.title;
    chats = chats.map((c) => (c.id === updated.id ? currentChat : c));
    renderChatsList();
    emitTo("hub", "chats-changed", {}).catch(() => {});
  } catch (e) {
    // Не глотаем ошибку молча — показываем её в чате, чтобы было видно, что переименовать не удалось.
    addErrorMessage(`Не удалось переименовать диалог: ${e}`);
  }
}

function detectRenameRequest(text) {
  const t = String(text || "").toLowerCase();
  // Просьбы вида «поменяй название», «переименуй диалог», «назови диалог ...» обрабатываются локально:
  // модель не умеет писать в UI, она только предлагает варианты текстом (см. скриншот бага).
  const patterns = [
    /переименуй(?:\s+этот)?(?:\s+диалог|\s+чат)?\s*(?:в|на|:)?\s*(.+)/i,
    /поменяй\s+(?:название|заголовок)(?:\s+этого)?(?:\s+диалога|\s+чата)?\s*(?:в|на|:)?\s*(.+)/i,
    /смени\s+(?:название|заголовок)(?:\s+этого)?(?:\s+диалога|\s+чата)?\s*(?:в|на|:)?\s*(.+)/i,
    /назови\s+(?:этот\s+)?(?:диалог|чат)\s+(.+)/i,
    /название\s+(?:диалога|чата)\s*(?:—|:|-)?\s*(.+)/i,
  ];
  for (const re of patterns) {
    const m = t.match(re);
    if (m && m[1] && m[1].trim().length >= 2) return m[1].trim().replace(/["«»]/g, "").replace(/\.$/, "").trim();
  }
  return null;
}

async function persistCurrent(extra = {}) {
  if (!currentChat?.id) return null;
  const payload = { ...currentChat, ...extra, messages: historyOf(currentChat) };
  try {
    const saved = await invoke("save_chat", { chat: payload });
    currentChat = saved;
    chats = [saved, ...chats.filter((c) => c.id !== saved.id)];
    renderChatsList();
    return saved;
  } catch { return null; }
}

function bindEvents() {
  UI.sendBtn.addEventListener("click", () => send(UI.input.value));

  UI.input.addEventListener("keydown", (event) => {
    if (event.key === "Enter" && !event.shiftKey) { event.preventDefault(); send(UI.input.value); }
  });
  UI.input.addEventListener("input", autoResizeInput);

  UI.closeChatBtn.addEventListener("click", () => { invoke("hide_chat", { instanceId: INSTANCE_ID }).catch(() => {}); });
  UI.hubBtn.addEventListener("click", () => { invoke("show_hub").catch(() => {}); });
  UI.modelPill?.addEventListener("click", () => { invoke("show_hub").catch(() => {}); });

  UI.newChatBtn.addEventListener("click", async () => {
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
  UI.renameBtn?.addEventListener("click", renameCurrentChat);
  UI.chatTitleInput?.addEventListener("keydown", (e) => { if (e.key === "Enter") { e.preventDefault(); renameCurrentChat(); } });
  UI.chatTitleInput?.addEventListener("blur", renameCurrentChat);

  UI.offerExplain.addEventListener("click", () => {
    const text = offerText; hideOffer();
    send(`Объясни, пожалуйста, следующий текст:\n\n"""${text}"""`);
  });
  UI.offerTranslate.addEventListener("click", () => {
    const text = offerText; hideOffer();
    send(`Переведи следующий текст на русский язык. Если он уже на русском — переведи на английский:\n\n"""${text}"""`);
  });
  UI.offerDismiss.addEventListener("click", hideOffer);

  window.addEventListener("keydown", (event) => {
    if (event.key === "Escape") {
      if (UI.chatsPanel && !UI.chatsPanel.hidden) toggleChatsPanel(false);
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
  const bubble = document.createElement("div");
  bubble.className = "bubble";
  bubble.textContent = text;
  msg.appendChild(bubble);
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
  UI.sendBtn.disabled = value;
  UI.input.disabled = value;
}

async function send(text) {
  const trimmed = (text || "").trim();
  if (!trimmed || busy) return;
  setBusy(true);
  const chat = await ensureCurrentChat();

  // Локальная команда переименования: если пользователь просит переименовать диалог —
  // применяем прямо здесь, а модели подсовываем короткую системную подсказку, чтобы она
  // не отвечала «не могу» и не угадывала варианты вместо действия.
  const renameTarget = detectRenameRequest(trimmed);
  if (renameTarget) {
    const title = renameTarget.replace(/\s+/g, " ").slice(0, 80) || "Новый диалог";
    addUserMessage(trimmed);
    UI.input.value = "";
    autoResizeInput();
    try {
      const updated = await invoke("rename_chat", { chatId: currentChat.id, title });
      currentChat = { ...updated, titleManuallySet: true };
      if (UI.chatTitleInput) UI.chatTitleInput.value = currentChat.title;
      chats = chats.map((c) => (c.id === updated.id ? currentChat : c));
      renderChatsList();
      emitTo("hub", "chats-changed", {}).catch(() => {});
      addAssistantMessage(`Готово — диалог теперь называется «${currentChat.title}».`, []);
    } catch (e) {
      addErrorMessage(`Не удалось переименовать диалог: ${e}`);
    }
    setBusy(false);
    UI.input.focus();
    return;
  }

  const vagueRename = /переимен|название.{0,20}диалог|поменяй.{0,20}название|смени.{0,20}название/i.test(trimmed);
  addUserMessage(trimmed);
  UI.input.value = "";
  autoResizeInput();
  const typing = addTyping();

  emitTo(OVERLAY_LABEL, "emotion-changed", { emotion: "thinking", autoResetMs: 0 }).catch(() => {});

  try {
    config = await invoke("load_config");
    const agent = (config.agents || []).find((a) => a.id === INSTANCE_ID) || config.agents?.[0];
    const emotions = agentEmotions(config, INSTANCE_ID);
    const limit = clamp(Number(config.api.context_limit) || 16, 2, 64);
    const prior = historyOf(chat).filter((m) => ["user", "assistant"].includes(m.role));
    const messages = [...prior, { role: "user", content: trimmed }].slice(-limit);
    // Если пользователь туманно попросил переименовать без нового названия — подсказываем модели,
    // что переименованием занимается интерфейс по полю заголовка над чатом, и предлагать варианты нужно
    // только если он прямо об этом попросит; название из следующего сообщения применит локальный обработчик выше.
    if (vagueRename) {
      messages.push({
        role: "system",
        content:
          "Пользователь просит переименовать этот диалог, но не указал новое название. " +
          "Не говори, что не можешь переименовать. Кратко скажи, что название меняется в поле заголовка над чатом, " +
          "и попроси прислать новое название одним сообщением — интерфейс применит его сам.",
      });
    }

    const result = await invoke("chat_completion", {
      request: {
        base_url: config.api.base_url,
        api_key: config.api.api_key || "",
        model: config.api.model,
        messages,
        emotions: emotions.map((i) => i.name),
        system_prompt: agent?.system_prompt ?? config.persona.system_prompt ?? "",
        grumpy_mode: Boolean(agent?.grumpy_mode ?? config.persona.grumpy_mode),
      },
    });

    const parsed = parseEmotionTag(result?.content || "", emotions);
    const clean = stripEmotionTag(parsed.text, emotions) || "(Модель вернула пустой ответ)";

    const updatedMessages = [...prior, { role: "user", content: trimmed }, { role: "assistant", content: clean }];
    currentChat = { ...(currentChat || chat), messages: updatedMessages };
    // Название придумывает сама нейросеть (см. suggestChatTitle ниже): короткая фраза в пару слов
    // по теме диалога. Не перезаписываем вручную заданное пользователем название.
    let nextTitle = currentChat.title;
    const userNamed = Boolean(currentChat?.titleManuallySet);
    if (!userNamed) {
      const suggested = await suggestChatTitle({
        config,
        agent,
        emotions,
        messages: updatedMessages,
        currentTitle: nextTitle,
        userText: trimmed,
      });
      nextTitle = suggested || nextTitle || "Новый диалог";
      if (nextTitle && nextTitle !== currentChat.title) {
        currentChat.title = nextTitle;
        if (UI.chatTitleInput) UI.chatTitleInput.value = nextTitle;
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
    await persistCurrent({ messages: updatedMessages, title: nextTitle, inputTokens: inTok, outputTokens: outTok, cost: Number(currentChat.cost || 0) + addedCost });
    // Если нейросеть переименовала диалог — обновляем список, чтобы новый заголовок был виден сразу.
    renderChatsList();
  } catch (error) {
    typing.remove();
    addErrorMessage(String(error));
    emitTo(OVERLAY_LABEL, "emotion-changed", { emotion: "angry", autoResetMs: 2000 }).catch(() => {});
    // Сохраняем сообщение пользователя даже при ошибке API — диалог не теряется.
    try {
      const prior = historyOf(currentChat);
      await persistCurrent({ messages: [...prior, { role: "user", content: trimmed }] });
    } catch {}
  } finally {
    setBusy(false);
    UI.input.focus();
  }
}

function showOffer(text) {
  offerText = text;
  UI.offerText.textContent = text;
  UI.offerCard.hidden = false;
}

function hideOffer() {
  offerText = "";
  UI.offerCard.hidden = true;
  UI.offerText.textContent = "";
}

init();
