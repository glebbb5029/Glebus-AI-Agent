import { t } from "./i18n.js";

/**
 * Каталог прав агента: политика выхода за пределы рабочей папки (`external_directory`)
 * и девять инструментов. Идентификаторы совпадают с Rust-стороной (`permission.rs` и `registry.rs`).
 */
export const TOOLS = Object.freeze([
  {
    id: "external_directory",
    label: "External directory access (external_directory)",
    hint: "Access to paths outside the chosen working directory; combined strictly with the tool permission (deny < ask < allow)",
    defaultValue: "deny",
    isPolicy: true,
  },
  { id: "read_file", label: "Read files", hint: "Reads text files and line ranges inside the working directory", defaultValue: "allow" },
  { id: "find_files", label: "Find files", hint: "Finds files by name pattern inside the working directory", defaultValue: "allow" },
  { id: "search_code", label: "Search code", hint: "Literal text search returning file path and line number", defaultValue: "allow" },
  { id: "create_file", label: "Create files", hint: "Creates new files without overwriting existing ones", defaultValue: "ask" },
  { id: "edit_file", label: "Edit files", hint: "Modifies files using unambiguous exact replacement", defaultValue: "ask" },
  { id: "run_command", label: "Run commands", hint: "Executes only programs listed in the command allowlist", defaultValue: "ask" },
  { id: "web_search", label: "Web search", hint: "Searches the web via provider search or Brave API key", defaultValue: "ask" },
  { id: "web_fetch", label: "Web fetch", hint: "Fetches public HTTPS pages without authentication", defaultValue: "ask" },
  { id: "task_plan", label: "Task plan", hint: "Manages the task checklist for the current dialog", defaultValue: "allow" },
]);

export const TOOL_IDS = Object.freeze(TOOLS.map((tool) => tool.id));

/** Компактное отображение пути к рабочей папке (последние 2 сегмента при длинном пути). */
export function formatWorkingDirShort(rawPath) {
  const clean = String(rawPath || "").trim();
  if (!clean) return "";
  const parts = clean.split(/[\\/]+/).filter(Boolean);
  if (parts.length <= 2) return clean;
  const sep = clean.includes("\\") ? "\\" : "/";
  return `…${sep}${parts.slice(-2).join(sep)}`;
}

export const PERMISSION_VALUES = Object.freeze(["deny", "ask", "allow"]);

// Подпись значения — обязательна: состояния различаются не только цветом.
export const PERMISSION_LABELS = Object.freeze({
  deny: "Deny (deny)",
  ask: "Ask (ask)",
  allow: "Allow (allow)",
});

export function getPermissionLabel(value) {
  return t(`perm.${value}`) || PERMISSION_LABELS[value] || value;
}

export function getToolLabel(tool) {
  return t(`tool.${tool.id}.label`) || tool.label;
}

export function getToolHint(tool) {
  return t(`tool.${tool.id}.hint`) || tool.hint;
}

export function isPermissionValue(value) {
  return PERMISSION_VALUES.includes(value);
}

/**
 * Права одного агента. Отсутствующее значение — умолчание инструмента;
 * неизвестное значение — deny; неизвестные инструменты отбрасываются.
 * Наследования чужого allow нет.
 */
export function normalizeToolPermissions(raw) {
  const out = {};
  for (const tool of TOOLS) {
    const value = raw?.[tool.id];
    if (isPermissionValue(value)) out[tool.id] = value;
    // Ключа нет (старый профиль) — умолчание инструмента; есть, но кривой — deny.
    else if (value === undefined) out[tool.id] = tool.defaultValue;
    else out[tool.id] = "deny";
  }
  return out;
}

/** Права ещё настроены не полностью: нет поля или не хватает значений. */
export function hasPartialPermissions(agent) {
  if (!agent?.tool_permissions || typeof agent.tool_permissions !== "object") return true;
  return TOOL_IDS.some((toolId) => !(toolId in agent.tool_permissions));
}

function markPermissionClass(select, value) {
  select.classList.remove("perm-deny", "perm-ask", "perm-allow");
  select.classList.add(`perm-${value}`);
}

/** Строка одного инструмента или политики: описание действия и выбор права. */
export function createToolPermissionRow(tool, value, { onChange } = {}) {
  const row = document.createElement("div");
  row.className = tool.isPolicy ? "tool-perm-row is-policy" : "tool-perm-row";
  row.dataset.tool = tool.id;

  const main = document.createElement("div");
  main.className = "tool-perm-main";
  const name = document.createElement("div");
  name.className = "tool-perm-name";
  const labelText = getToolLabel(tool);
  name.textContent = labelText;
  if (tool.isPolicy) {
    const badge = document.createElement("span");
    badge.className = "perm-policy-badge";
    badge.textContent = t("tools.policy.badge");
    name.appendChild(badge);
  }
  const hint = document.createElement("small");
  hint.className = "tool-perm-hint";
  hint.textContent = getToolHint(tool);
  main.append(name, hint);

  const select = document.createElement("select");
  select.dataset.permissionSelect = tool.id;
  select.setAttribute("aria-label", labelText);
  for (const v of PERMISSION_VALUES) {
    const option = document.createElement("option");
    option.value = v;
    option.textContent = getPermissionLabel(v);
    select.appendChild(option);
  }
  select.value = value;
  select.dataset.savedValue = value;
  markPermissionClass(select, value);
  select.addEventListener("change", () => onChange?.(tool, select));

  row.append(main, select);
  return { row, select };
}

/**
 * Сохранение пары «агент × инструмент» сразу. dataset.savedValue хранит
 * последнее записанное значение; при ошибке выбор откатывается к нему и
 * вызывается onError. Разрешение принимается только из Rust — ответ
 * set_tool_permission и есть запись.
 */
export async function saveToolPermission(select, { agentId, toolId, invoke, onSuccess, onError }) {
  const saved = select.dataset.savedValue ?? select.value;
  const next = select.value;
  if (saved === next) return true;
  select.disabled = true;
  try {
    await invoke("set_tool_permission", { agentId, tool: toolId, permission: next });
    select.dataset.savedValue = next;
    markPermissionClass(select, next);
    onSuccess?.({ agentId, toolId, permission: next });
    return true;
  } catch (error) {
    select.value = saved;
    markPermissionClass(select, saved);
    onError?.(error, { agentId, toolId, permission: next });
    return false;
  } finally {
    select.disabled = false;
  }
}

/**
 * Абсолютный путь к EXE: буква диска или UNC-путь. Запуск по относительному
 * пути запрещён всегда — запись вне этих форм блокируется.
 */
export function isAbsoluteExePath(value) {
  const path = String(value || "").trim();
  return /^[a-zA-Z]:[\\/]/.test(path) || path.startsWith("\\\\");
}

/**
 * Шаблон аргументов: токены через пробел; двойные кавычки собирают один
 * токен с пробелами внутри; "*" — шаблонный «любой аргумент» (сопоставляет
 * Rust-сторона).
 */
export function parseArgsTemplate(raw) {
  const text = String(raw ?? "").trim();
  if (!text) return [];
  const tokens = [];
  for (const match of text.matchAll(/"([^"]*)"|(\S+)/g)) {
    tokens.push(match[1] ?? match[2]);
  }
  return tokens;
}

/** Обратное к parseArgsTemplate: токены с пробелами берутся в кавычки. */
export function formatArgsTemplate(args) {
  return (args ?? [])
    .map((token) => (/\s/.test(token) ? `"${token}"` : token))
    .join(" ");
}

/**
 * Записи из config.json приводятся к строгой форме { exe, args }:
 * без exe — запись не имеет смысла и отбрасывается, кривые args — [].
 */
export function normalizeAllowlistEntries(raw) {
  if (!Array.isArray(raw)) return [];
  const out = [];
  for (const item of raw) {
    if (!item || typeof item !== "object") continue;
    const exe = String(item.exe || "").trim();
    if (!exe) continue;
    const args = Array.isArray(item.args) ? item.args.map((arg) => String(arg)) : [];
    out.push({ exe, args });
  }
  return out;
}

const cloneEntries = (entries) => entries.map((entry) => ({ exe: entry.exe, args: [...entry.args] }));

/**
 * Валидация записи перед сохранением: абсолютный путь обязателен, аргументы
 * — шаблон. Возвращает { entry } или { error } — никогда оба и никогда ни то ни другое.
 */
export function toAllowlistEntry(exeValue, argsValue) {
  const exe = String(exeValue || "").trim();
  if (!exe) return { error: "Укажите абсолютный путь к программе, например C:\\Program Files\\Git\\bin\\git.exe" };
  if (!isAbsoluteExePath(exe)) {
    return {
      error: `Путь должен быть абсолютным (буква диска или UNC), например C:\\Program Files\\app.exe. Получено: ${exe}`,
    };
  }
  return { entry: { exe, args: parseArgsTemplate(argsValue) } };
}

function markInvalid(exeInput, message) {
  exeInput.classList.add("invalid");
  exeInput.setAttribute("title", message);
}

function clearInvalid(exeInput) {
  exeInput.classList.remove("invalid");
  exeInput.removeAttribute("title");
}

/**
 * Редактор белого списка. Каждая правка (изменение поля, добавление,
 * удаление) валидируется и сохраняет список целиком через
 * set_command_allowlist — сразу и переживая перезапуск. При ошибке записи
 * состояние откатывается к последнему сохранённому списку.
 */
export function createAllowlistController({ host, entries, invoke, onValidationError, onSaveError, onSaved } = {}) {
  let list = normalizeAllowlistEntries(entries);
  let lastSaved = cloneEntries(list);

  async function persist() {
    const payload = list.map((entry) => ({ exe: entry.exe, args: [...entry.args] }));
    // PR 1 контракт: set_command_allowlist(entries: Vec<AllowlistEntry>).
    await invoke("set_command_allowlist", { entries: payload });
    lastSaved = cloneEntries(list);
  }

  function renderEmptyState() {
    const empty = document.createElement("p");
    empty.className = "muted allow-empty";
    empty.textContent = t("allowlist.empty");
    host.appendChild(empty);
  }

  function renderRow(entry, index) {
    const row = document.createElement("div");
    row.className = "allow-row";

    const exe = document.createElement("input");
    exe.type = "text";
    exe.spellcheck = false;
    exe.value = entry.exe;
    exe.dataset.exeInput = "";
    exe.placeholder = "C:\\Program Files\\Git\\bin\\git.exe";
    exe.setAttribute("aria-label", `Путь к программе — запись ${index + 1}`);
    if (!isAbsoluteExePath(entry.exe)) markInvalid(exe, "Путь не абсолютный — такая команда будет заблокирована");

    const args = document.createElement("input");
    args.type = "text";
    args.spellcheck = false;
    args.value = formatArgsTemplate(entry.args);
    args.dataset.argsInput = "";
    args.placeholder = t("allowlist.args_placeholder");
    args.setAttribute("aria-label", `Args ${index + 1}`);

    const removeBtn = document.createElement("button");
    removeBtn.type = "button";
    removeBtn.className = "btn mini danger-icon";
    removeBtn.textContent = t("btn.delete");

    async function commitEdit() {
      const result = toAllowlistEntry(exe.value, args.value);
      if (result.error) {
        markInvalid(exe, result.error);
        onValidationError?.(result.error);
        return false;
      }
      clearInvalid(exe);
      list[index] = result.entry;
      try {
        await persist();
        onSaved?.();
        return true;
      } catch (error) {
        list = cloneEntries(lastSaved);
        render();
        onSaveError?.(error);
        return false;
      }
    }

    exe.addEventListener("change", () => commitEdit().catch((error) => onSaveError?.(error)));
    args.addEventListener("change", () => commitEdit().catch((error) => onSaveError?.(error)));
    removeBtn.addEventListener("click", async () => {
      const previous = cloneEntries(list);
      list = list.filter((_, i) => i !== index);
      try {
        await persist();
        render();
        onSaved?.();
      } catch (error) {
        list = previous;
        render();
        onSaveError?.(error);
      }
    });

    row.append(exe, args, removeBtn);
    return row;
  }

  function render() {
    if (!host) return;
    host.replaceChildren();
    if (!list.length) {
      renderEmptyState();
      return;
    }
    const fragment = document.createDocumentFragment();
    list.forEach((entry, index) => fragment.appendChild(renderRow(entry, index)));
    host.appendChild(fragment);
  }

  /** Добавляет проверенную запись; невалидная — отклоняется без сохранения. */
  async function add(entry) {
    const result = toAllowlistEntry(entry?.exe, formatArgsTemplate(entry?.args ?? []));
    if (result.error) {
      onValidationError?.(result.error);
      return false;
    }
    list.push(result.entry);
    try {
      await persist();
      render();
      onSaved?.();
      return true;
    } catch (error) {
      list = cloneEntries(lastSaved);
      render();
      onSaveError?.(error);
      return false;
    }
  }

  return {
    render,
    add,
    getEntries: () => cloneEntries(list),
  };
}

/** Скелет по форме карточки на время загрузки конфигурации. */
export function renderSkeletonRows(host, rows = 3, className = "skeleton-row") {
  if (!host) return;
  host.replaceChildren();
  const fragment = document.createDocumentFragment();
  for (let i = 0; i < rows; i += 1) {
    const row = document.createElement("div");
    row.className = className;
    row.setAttribute("aria-hidden", "true");
    fragment.appendChild(row);
  }
  host.appendChild(fragment);
}
