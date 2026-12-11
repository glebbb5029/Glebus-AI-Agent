import { invoke } from "@tauri-apps/api/core";
import { emitTo, listen } from "@tauri-apps/api/event";
import { openUrl } from "@tauri-apps/plugin-opener";
import { marked } from "marked";
import DOMPurify from "dompurify";
import hljs from "highlight.js/lib/common";
import "highlight.js/styles/github-dark.min.css";

import {
  clamp,
  formatCost,
  formatTokens,
  normalizeEmotions,
  parseEmotionTag,
  stripEmotionTag,
} from "./shared.js";

const $ = (id) => document.getElementById(id);

const UI = {
  messages: $("messages"),
  emptyState: $("emptyState"),
  input: $("input"),
  sendBtn: $("sendBtn"),
  modelPill: $("modelPill"),
  sessionMini: $("sessionMini"),
  newChatBtn: $("newChatBtn"),
  hubBtn: $("hubBtn"),
  closeChatBtn: $("closeChatBtn"),
  offerCard: $("offerCard"),
  offerText: $("offerText"),
  offerExplain: $("offerExplain"),
  offerTranslate: $("offerTranslate"),
  offerDismiss: $("offerDismiss"),
};

let config = null;
let history = [];
let busy = false;
let offerText = "";

marked.setOptions({ gfm: true, breaks: true });

// ---------------------------------------------------------------------------

async function init() {
  try {
    config = await invoke("load_config");
  } catch {
    config = null;
  }
  renderModel();
  updateSession(config?.session || {});
  bindEvents();

  await listen("clipboard-offer", (event) => {
    const text = event.payload?.text;
    if (typeof text === "string" && text.trim()) {
      showOffer(text);
      // Подтверждаем получение, чтобы отложенный текст не всплыл повторно.
      invoke("take_pending_clipboard").catch(() => {});
    }
  });

  await listen("usage-updated", (event) => {
    updateSession(event.payload || {});
  });

  await listen("config-changed", async () => {
    try {
      config = await invoke("load_config");
      renderModel();
    } catch {
      /* не критично */
    }
  });

  try {
    const pending = await invoke("take_pending_clipboard");
    if (typeof pending === "string" && pending.trim()) showOffer(pending);
  } catch {
    /* нет отложенного текста */
  }
}

function renderModel() {
  const model = config?.api?.model || "модель не выбрана";
  UI.modelPill.textContent = model;
  UI.modelPill.title = "Сменить модель можно в Хабе настроек";
}

function updateSession(session) {
  const input = session.inputTokens ?? session.input_tokens ?? 0;
  const output = session.outputTokens ?? session.output_tokens ?? 0;
  const cost = session.cost ?? 0;
  UI.sessionMini.textContent = `${formatTokens(input)} / ${formatTokens(output)} · ${formatCost(cost)}`;
}

function bindEvents() {
  UI.sendBtn.addEventListener("click", () => send(UI.input.value));

  UI.input.addEventListener("keydown", (event) => {
    if (event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      send(UI.input.value);
    }
  });
  UI.input.addEventListener("input", autoResizeInput);

  UI.closeChatBtn.addEventListener("click", () => {
    invoke("hide_chat").catch(() => {});
  });

  UI.hubBtn.addEventListener("click", () => {
    invoke("show_hub").catch(() => {});
  });

  UI.modelPill.addEventListener("click", () => {
    invoke("show_hub").catch(() => {});
  });

  UI.newChatBtn.addEventListener("click", () => {
    history = [];
    UI.messages.innerHTML = "";
    UI.messages.appendChild(UI.emptyState);
    UI.emptyState.hidden = false;
    hideOffer();
  });

  UI.offerExplain.addEventListener("click", () => {
    const text = offerText;
    hideOffer();
    send(`Объясни, пожалуйста, следующий текст:\n\n"""${text}"""`);
  });

  UI.offerTranslate.addEventListener("click", () => {
    const text = offerText;
    hideOffer();
    send(
      `Переведи следующий текст на русский язык. Если он уже на русском — переведи на английский:\n\n"""${text}"""`
    );
  });

  UI.offerDismiss.addEventListener("click", hideOffer);

  window.addEventListener("keydown", (event) => {
    if (event.key === "Escape") {
      invoke("hide_chat").catch(() => {});
    }
  });
}

function autoResizeInput() {
  UI.input.style.height = "auto";
  UI.input.style.height = `${Math.min(110, UI.input.scrollHeight)}px`;
}

function scrollToBottom() {
  UI.messages.scrollTop = UI.messages.scrollHeight;
}

function hideEmpty() {
  if (UI.emptyState.parentElement === UI.messages) {
    UI.emptyState.hidden = true;
  }
}

function addUserMessage(text) {
  hideEmpty();
  const msg = document.createElement("div");
  msg.className = "msg user";
  const bubble = document.createElement("div");
  bubble.className = "bubble";
  bubble.textContent = text;
  msg.appendChild(bubble);
  UI.messages.appendChild(msg);
  scrollToBottom();
}

function addAssistantMarkdown(text, emotions) {
  const list = normalizeEmotions(emotions);
  // Гарантированно вырезаем ведущий тег перед рендером Markdown и переключаем эмоцию.
  const parsed = parseEmotionTag(text, list);
  const clean = stripEmotionTag(parsed.text, list) || parsed.text;
  // Отправляем эмоцию всегда (включая IDLE), чтобы спрайт не залипал в THINKING.
  emitTo("overlay", "emotion-changed", {
    emotion: parsed.emotion || "idle",
    autoResetMs: 2000,
  }).catch(() => {});
  hideEmpty();
  const msg = document.createElement("div");
  msg.className = "msg assistant";
  const bubble = document.createElement("div");
  bubble.className = "bubble";
  bubble.innerHTML = renderMarkdown(clean);
  msg.appendChild(bubble);
  UI.messages.appendChild(msg);
  scrollToBottom();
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
  const clean = DOMPurify.sanitize(raw, {
    USE_PROFILES: { html: true },
    ADD_ATTR: ["target", "rel"],
  });
  const wrapper = document.createElement("div");
  wrapper.innerHTML = clean;

  wrapper.querySelectorAll("pre code").forEach((block) => {
    try {
      hljs.highlightElement(block);
    } catch {
      /* неизвестный язык — оставляем как есть */
    }
  });

  wrapper.querySelectorAll("a[href]").forEach((link) => {
    link.addEventListener("click", (event) => {
      event.preventDefault();
      const href = link.getAttribute("href");
      if (href && /^https?:/i.test(href)) {
        openUrl(href).catch(() => {});
      }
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
  addUserMessage(trimmed);
  UI.input.value = "";
  autoResizeInput();
  const typing = addTyping();

  emitTo("overlay", "emotion-changed", {
    emotion: "thinking",
    autoResetMs: 0,
  }).catch(() => {});

  try {
    config = await invoke("load_config");
    const emotions = normalizeEmotions(config.character?.emotions);
    const limit = clamp(Number(config.api.context_limit) || 16, 2, 64);
    const messages = [...history, { role: "user", content: trimmed }].slice(-limit);

    const result = await invoke("chat_completion", {
      request: {
        base_url: config.api.base_url,
        api_key: config.api.api_key || "",
        model: config.api.model,
        messages,
        emotions: emotions.map((item) => item.name),
        system_prompt: config.persona.system_prompt || "",
        grumpy_mode: Boolean(config.persona.grumpy_mode),
      },
    });

    const parsed = parseEmotionTag(result?.content || "", emotions);
    const clean =
      stripEmotionTag(parsed.text, emotions) || "(Модель вернула пустой ответ)";

    history.push({ role: "user", content: trimmed });
    history.push({ role: "assistant", content: clean });
    if (history.length > limit * 2) {
      history = history.slice(-limit * 2);
    }

    typing.remove();
    // addAssistantMarkdown сам гарантированно вырежет тег и переключит эмоцию overlay.
    addAssistantMarkdown(result?.content || clean, emotions);

    const session = await invoke("add_session_usage", {
      inputTokens: Number(result?.inputTokens) || 0,
      outputTokens: Number(result?.outputTokens) || 0,
    });
    updateSession(session || {});
    emitTo("hub", "usage-updated", session).catch(() => {});
  } catch (error) {
    typing.remove();
    addErrorMessage(String(error));
    emitTo("overlay", "emotion-changed", {
      emotion: "angry",
      autoResetMs: 2000,
    }).catch(() => {});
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
