/**
 * OpenCode-style chat commands ("/") and working-directory file mentions ("@").
 * Pure parsing/matching logic — covered by Vitest unit tests.
 */

import { t } from "./i18n.js";

export const SLASH_COMMANDS = Object.freeze([
  { name: "new", usage: "/new", descKey: "cmd.new", aliases: [] },
  { name: "clear", usage: "/clear", descKey: "cmd.clear", aliases: [] },
  { name: "compact", usage: "/compact", descKey: "cmd.compact", aliases: [] },
  { name: "undo", usage: "/undo", descKey: "cmd.undo", aliases: [] },
  { name: "redo", usage: "/redo", descKey: "cmd.redo", aliases: [] },
  { name: "model", usage: "/model [name]", descKey: "cmd.model", aliases: ["models"] },
  { name: "effort", usage: "/effort [off|low|medium|high|probe]", descKey: "cmd.effort", aliases: ["thinking"] },
  { name: "workdir", usage: "/workdir [path|clear]", descKey: "cmd.workdir", aliases: ["dir", "cd"] },
  { name: "permissions", usage: "/permissions [key deny|ask|allow]", descKey: "cmd.permissions", aliases: ["perms"] },
  { name: "plan", usage: "/plan", descKey: "cmd.plan", aliases: [] },
  { name: "sessions", usage: "/sessions", descKey: "cmd.sessions", aliases: ["chats"] },
  { name: "rename", usage: "/rename <title>", descKey: "cmd.rename", aliases: [] },
  { name: "export", usage: "/export", descKey: "cmd.export", aliases: [] },
  { name: "status", usage: "/status", descKey: "cmd.status", aliases: ["cost", "usage"] },
  { name: "stop", usage: "/stop", descKey: "cmd.stop", aliases: [] },
  { name: "lang", usage: "/lang [en|ru]", descKey: "cmd.lang", aliases: ["language"] },
  { name: "hub", usage: "/hub", descKey: "cmd.hub", aliases: ["settings"] },
  { name: "help", usage: "/help", descKey: "cmd.help", aliases: ["?"] },
]);

/** Resolves a command name or alias to its canonical SLASH_COMMANDS entry. */
export function findSlashCommand(rawName) {
  const key = String(rawName || "").trim().toLowerCase().replace(/^\/+/, "");
  if (!key) return null;
  return (
    SLASH_COMMANDS.find(
      (cmd) => cmd.name === key || cmd.aliases.includes(key)
    ) || null
  );
}

/** Parses a message starting with "/" into { command, name, argText, args }. Returns null if not a slash command. */
export function parseSlashInput(rawText) {
  const trimmed = String(rawText || "").trim();
  if (!trimmed.startsWith("/")) return null;
  const match = /^\/([^\s]+)(?:\s+([\s\S]*))?$/.exec(trimmed);
  if (!match) return null;
  const rawName = match[1].toLowerCase();
  const argText = (match[2] || "").trim();
  const args = argText ? argText.split(/\s+/).filter(Boolean) : [];
  return {
    rawName,
    command: findSlashCommand(rawName),
    argText,
    args,
  };
}

/** Filters slash commands for live autocomplete when input starts with "/" and has no whitespace yet. */
export function matchSlashAutocomplete(inputValue, cursorPos) {
  const before = String(inputValue || "").slice(0, cursorPos ?? inputValue.length);
  const match = /^\/([^\s]*)$/.exec(before);
  if (!match) return null;
  const query = match[1].toLowerCase();
  const items = SLASH_COMMANDS.filter(
    (cmd) =>
      !query ||
      cmd.name.startsWith(query) ||
      cmd.aliases.some((a) => a.startsWith(query)) ||
      cmd.name.includes(query)
  ).map((cmd) => ({
    ...cmd,
    description: t(cmd.descKey),
  }));
  return { query, start: 0, end: before.length, items };
}

/**
 * Autocompletes arguments for known slash commands when cursor is after "/cmd ".
 * Returns { start, end, items: [{ main, desc, insert }] } or null.
 */
export function matchSlashArgAutocomplete(inputValue, cursorPos, ctx = {}) {
  const text = String(inputValue || "");
  const pos = cursorPos ?? text.length;
  const before = text.slice(0, pos);
  const match = /^\/([^\s]+)\s+([\s\S]*)$/.exec(before);
  if (!match) return null;
  const cmd = findSlashCommand(match[1]);
  if (!cmd) return null;

  const argRaw = match[2];
  const trailingSpace = /\s$/.test(argRaw);
  const tokens = argRaw.trim() ? argRaw.trim().split(/\s+/) : [];
  const tokenIndex = trailingSpace ? tokens.length : Math.max(0, tokens.length - 1);
  const current = trailingSpace ? "" : (tokens[tokens.length - 1] || "");
  const start = pos - current.length;
  const q = current.toLowerCase();

  let candidates = [];
  if (cmd.name === "effort" && tokenIndex === 0) {
    const efforts = Array.isArray(ctx.efforts) && ctx.efforts.length ? ctx.efforts : ["low", "medium", "high"];
    const unique = [...new Set(["off", ...efforts, "probe"])];
    candidates = unique.map((v) => ({
      main: v,
      desc: v === "probe" ? "auto-detect" : v === "off" ? "disable" : "effort level",
      insert: v,
    }));
  } else if (cmd.name === "model" && tokenIndex === 0) {
    const models = Array.isArray(ctx.models) ? ctx.models : [];
    candidates = models.map((m) => ({ main: m, desc: "model", insert: m }));
  } else if (cmd.name === "lang" && tokenIndex === 0) {
    candidates = [
      { main: "en", desc: "English", insert: "en" },
      { main: "ru", desc: "Русский", insert: "ru" },
    ];
  } else if (cmd.name === "workdir" && tokenIndex === 0) {
    candidates = [{ main: "clear", desc: "reset dialog folder", insert: "clear" }];
  } else if (cmd.name === "permissions") {
    if (tokenIndex === 0) {
      const keys = Array.isArray(ctx.toolKeys) ? ctx.toolKeys : [];
      candidates = keys.map((k) => ({ main: k, desc: "permission key", insert: `${k} ` }));
    } else if (tokenIndex === 1) {
      candidates = ["deny", "ask", "allow"].map((v) => ({ main: v, desc: "policy", insert: v }));
    }
  }

  if (!candidates.length) return null;
  const filtered = candidates.filter((c) => !q || c.main.toLowerCase().includes(q));
  if (!filtered.length) return null;
  return { start, end: pos, items: filtered };
}

/**
 * Splits message text into plain-text and @file mention spans for safe syntax highlighting
 * both in the composer overlay and in rendered user bubbles.
 */
export function tokenizeAtMentions(text) {
  const source = String(text || "");
  const out = [];
  const regex = /(^|[\s(])(@[^\s@,;!?'"`()[\]{}]+)/g;
  let last = 0;
  let m;
  while ((m = regex.exec(source)) !== null) {
    const prefix = m[1];
    let token = m[2];
    let suffix = "";
    const trimmed = token.replace(/[.:]+$/, "");
    if (trimmed.length > 1) {
      suffix = token.slice(trimmed.length);
      token = trimmed;
    } else {
      continue;
    }
    const tokenStart = m.index + prefix.length;
    if (tokenStart > last) {
      out.push({ type: "text", value: source.slice(last, tokenStart) });
    }
    out.push({ type: "mention", value: token });
    last = tokenStart + token.length;
    if (suffix) {
      out.push({ type: "text", value: suffix });
      last += suffix.length;
    }
  }
  if (last < source.length) {
    out.push({ type: "text", value: source.slice(last) });
  }
  return out;
}

/**
 * Detects an active "@query" mention right before cursorPos (at line start or after whitespace).
 * Returns { query, start, end } or null.
 */
export function matchAtMention(inputValue, cursorPos) {
  const text = String(inputValue || "");
  const pos = cursorPos ?? text.length;
  const before = text.slice(0, pos);
  const match = /(?:^|[\s(])@([^\s@]*)$/.exec(before);
  if (!match) return null;
  const query = match[1];
  const atIndex = before.lastIndexOf("@");
  return { query, start: atIndex, end: pos };
}

/**
 * Extracts unique relative file paths referenced via "@path/to/file" in message text.
 * Ignores email addresses (character before "@" must be start-of-string or whitespace/open-paren).
 */
export function extractAtMentions(text) {
  const source = String(text || "");
  const seen = new Set();
  const out = [];
  const regex = /(?:^|[\s(])@([^\s@,;!?'"`()[\]{}]+)/g;
  let m;
  while ((m = regex.exec(source)) !== null) {
    const candidate = m[1].replace(/[.:]+$/, "");
    if (!candidate || seen.has(candidate)) continue;
    seen.add(candidate);
    out.push(candidate);
  }
  return out;
}

/** Formats Markdown help text listing every slash command and @file mention syntax. */
export function formatCommandsHelp(lang) {
  const lines = SLASH_COMMANDS.map(
    (cmd) => `- \`${cmd.usage}\` — ${t(cmd.descKey, {}, lang)}`
  );
  const header = lang === "ru"
    ? "**Доступные команды:**"
    : "**Available commands:**";
  const atNote = lang === "ru"
    ? "\n\n**Файлы из рабочей папки:** введите `@путь/к/файлу` (автодополнение открывается после `@`), чтобы прикрепить файл к сообщению."
    : "\n\n**Working-folder files:** type `@path/to/file` (autocomplete opens after `@`) to attach files from the active working directory.";
  return `${header}\n${lines.join("\n")}${atNote}`;
}
