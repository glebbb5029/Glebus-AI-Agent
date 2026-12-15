import { invoke } from "@tauri-apps/api/core";
import { beforeEach, describe, expect, test, vi } from "vitest";

import {
  TOOLS,
  TOOL_IDS,
  createToolPermissionRow,
  formatWorkingDirShort,
  hasPartialPermissions,
  normalizeToolPermissions,
  saveToolPermission,
} from "../src/js/hubTools.js";

beforeEach(() => {
  // Заглушка IPC-моста Tauri: реальный invoke читает его на каждый вызов
  // (node_modules/@tauri-apps/api/core.js:341 — window.__TAURI_INTERNALS__.invoke).
  window.__TAURI_INTERNALS__ = { invoke: vi.fn().mockResolvedValue(null) };
  window.__TAURI__ = { invoke: window.__TAURI_INTERNALS__.invoke };
});

describe("нормализация прав", () => {
  test("десять ключей (external_directory + 9 инструментов), отсутствующее значение → умолчание", () => {
    const perms = normalizeToolPermissions(undefined);
    expect(Object.keys(perms)).toHaveLength(10);
    expect(perms.external_directory).toBe("deny");
    expect(perms.read_file).toBe("allow");
    expect(perms.find_files).toBe("allow");
    expect(perms.search_code).toBe("allow");
    expect(perms.task_plan).toBe("allow");
    expect(perms.create_file).toBe("ask");
    expect(perms.run_command).toBe("ask");
    expect(perms.web_search).toBe("ask");
  });

  test("неизвестное значение → deny, неизвестный инструмент отбрасывается", () => {
    const perms = normalizeToolPermissions({
      read_file: "полный_доступ",
      create_file: "ask",
      external_directory: "всё_можно",
      hacker_tool: "allow",
    });
    expect(perms.read_file).toBe("deny");
    expect(perms.create_file).toBe("ask");
    expect(perms.external_directory).toBe("deny");
    expect(perms.hacker_tool).toBeUndefined();
  });

  test("наследования чужого allow нет: каждый инструмент и external_directory нормализуются сами", () => {
    const perms = normalizeToolPermissions({ edit_file: "allow" });
    expect(perms.edit_file).toBe("allow");
    expect(perms.external_directory).toBe("deny");
    expect(perms.web_fetch).toBe("ask");
    expect(perms.run_command).toBe("ask");
  });

  test("каталог TOOLS содержит external_directory и девять инструментов из спецификации", () => {
    expect(TOOL_IDS).toEqual([
      "external_directory",
      "read_file",
      "find_files",
      "search_code",
      "create_file",
      "edit_file",
      "run_command",
      "web_search",
      "web_fetch",
      "task_plan",
    ]);
  });

  test("подписи значений различают состояния словами, не только цветом", () => {
    expect(TOOLS.length).toBe(10);
    const { row, select } = createToolPermissionRow(TOOLS[0], "deny");
    expect(row.classList.contains("is-policy")).toBe(true);
    const labels = [...select.options].map((o) => o.textContent);
    expect(new Set(labels).size).toBe(3);
    expect(labels.every((label) => /(deny|ask|allow)/.test(label))).toBe(true);
  });

  test("сокращение пути рабочей папки сохраняет последние сегменты", () => {
    expect(formatWorkingDirShort("")).toBe("");
    expect(formatWorkingDirShort("C:\\Projects")).toBe("C:\\Projects");
    expect(formatWorkingDirShort("C:\\Users\\Glebus\\Projects\\App")).toBe("…\\Projects\\App");
    expect(formatWorkingDirShort("/home/user/projects/app")).toBe("…/projects/app");
  });

  test("частичные данные: агент без поля или с неполным набором — частичный", () => {
    expect(hasPartialPermissions({ id: "main" })).toBe(true);
    expect(hasPartialPermissions({ id: "main", tool_permissions: { read_file: "allow" } })).toBe(true);
    const full = {};
    for (const tool of TOOLS) full[tool.id] = "ask";
    expect(hasPartialPermissions({ id: "main", tool_permissions: full })).toBe(false);
  });
});

describe("сохранение пары «агент × инструмент» (мок window.__TAURI__.invoke)", () => {
  test("успех: invoke получает имя команды и аргументы, выбор остаётся", async () => {
    const tauriInvoke = vi.fn().mockResolvedValue(null);
    window.__TAURI_INTERNALS__ = { invoke: tauriInvoke };
    window.__TAURI__ = { invoke: tauriInvoke };

    const { select } = createToolPermissionRow(TOOLS[4], "ask");
    select.value = "allow";
    const ok = await saveToolPermission(select, { agentId: "main", toolId: "create_file", invoke });

    expect(ok).toBe(true);
    // Реальный invoke Tauri передаёт (cmd, args, options) — проверяем первые два аргумента.
    expect(tauriInvoke.mock.calls[0]?.[0]).toBe("set_tool_permission");
    expect(tauriInvoke.mock.calls[0]?.[1]).toEqual({
      agentId: "main",
      tool: "create_file",
      permission: "allow",
    });
    expect(select.value).toBe("allow");
    expect(select.dataset.savedValue).toBe("allow");
    expect(select.disabled).toBe(false);
  });

  test("сохранение external_directory идёт через set_tool_permission", async () => {
    const tauriInvoke = vi.fn().mockResolvedValue(null);
    window.__TAURI_INTERNALS__ = { invoke: tauriInvoke };
    window.__TAURI__ = { invoke: tauriInvoke };

    const { select } = createToolPermissionRow(TOOLS[0], "deny");
    select.value = "ask";
    const ok = await saveToolPermission(select, {
      agentId: "main",
      toolId: "external_directory",
      invoke,
    });

    expect(ok).toBe(true);
    expect(tauriInvoke.mock.calls[0]?.[0]).toBe("set_tool_permission");
    expect(tauriInvoke.mock.calls[0]?.[1]).toEqual({
      agentId: "main",
      tool: "external_directory",
      permission: "ask",
    });
    expect(select.value).toBe("ask");
    expect(select.dataset.savedValue).toBe("ask");
  });

  test("ошибка записи: значение откатывается, вызывается onError, выбор снова доступен", async () => {
    const tauriInvoke = vi.fn().mockRejectedValue("диск недоступен");
    window.__TAURI_INTERNALS__ = { invoke: tauriInvoke };

    const { select } = createToolPermissionRow(TOOLS[6], "ask");
    select.value = "allow";
    let reported;
    const ok = await saveToolPermission(select, {
      agentId: "main",
      toolId: "run_command",
      invoke,
      onError: (error) => {
        reported = error;
      },
    });

    expect(ok).toBe(false);
    expect(tauriInvoke.mock.calls[0]?.[0]).toBe("set_tool_permission");
    expect(tauriInvoke.mock.calls[0]?.[1]).toEqual({
      agentId: "main",
      tool: "run_command",
      permission: "allow",
    });
    expect(select.value).toBe("ask");
    expect(select.dataset.savedValue).toBe("ask");
    expect(reported).toBe("диск недоступен");
    expect(select.disabled).toBe(false);
  });

  test("изменение на уже сохранённое значение не вызывает invoke", async () => {
    const tauriInvoke = vi.fn().mockResolvedValue(null);
    window.__TAURI_INTERNALS__ = { invoke: tauriInvoke };

    const { select } = createToolPermissionRow(TOOLS[1], "allow");
    const ok = await saveToolPermission(select, { agentId: "main", toolId: "read_file", invoke });

    expect(ok).toBe(true);
    expect(tauriInvoke).not.toHaveBeenCalled();
  });

  test("повторное согласие: после отката следующий успешный вызов записывает новое значение", async () => {
    const tauriInvoke = vi.fn().mockRejectedValueOnce("сбой").mockResolvedValueOnce(null);
    window.__TAURI_INTERNALS__ = { invoke: tauriInvoke };

    const { select } = createToolPermissionRow(TOOLS[9], "ask");
    select.value = "deny";
    await saveToolPermission(select, { agentId: "main", toolId: "task_plan", invoke });
    expect(select.value).toBe("ask");

    select.value = "deny";
    const ok = await saveToolPermission(select, { agentId: "main", toolId: "task_plan", invoke });
    expect(ok).toBe(true);
    expect(select.value).toBe("deny");
    expect(select.dataset.savedValue).toBe("deny");
    expect(tauriInvoke).toHaveBeenCalledTimes(2);
  });
});
