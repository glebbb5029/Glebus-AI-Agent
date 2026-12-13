import { JSDOM } from "jsdom";
import { describe, expect, test, vi } from "vitest";

import {
  createAllowlistController,
  formatArgsTemplate,
  isAbsoluteExePath,
  parseArgsTemplate,
  toAllowlistEntry,
} from "../src/js/hubTools.js";

const doc = new JSDOM("<!doctype html><body></body>").window.document;

const GIT_ENTRY = { exe: "C:\\Program Files\\Git\\bin\\git.exe", args: ["status", "*"] };

describe("валидация абсолютного пути", () => {
  test.each([
    ["C:\\Windows\\System32\\where.exe", true],
    ["c:/tools/git.exe", true],
    ["\\\\server\\share\\tool.exe", true],
    ["git.exe", false],
    ["./tool.exe", false],
    ["C:tool.exe", false],
    ["", false],
    [null, false],
  ])("isAbsoluteExePath(%j) → %j", (value, expected) => {
    expect(isAbsoluteExePath(value)).toBe(expected);
  });

  test("относительный путь отклоняется с сообщением, запись не создаётся", () => {
    const result = toAllowlistEntry("git.exe", "status");
    expect(result.error).toBeTruthy();
    expect(result.entry).toBeUndefined();
  });

  test("пустой путь отклоняется", () => {
    const result = toAllowlistEntry("   ", "");
    expect(result.error).toBeTruthy();
  });

  test("валидная запись сохраняется с распарсенными аргументами", () => {
    const result = toAllowlistEntry("  C:\\tools\\where.exe  ", "*");
    expect(result.error).toBeUndefined();
    expect(result.entry).toEqual({ exe: "C:\\tools\\where.exe", args: ["*"] });
  });
});

describe("шаблон аргументов", () => {
  test("токены через пробел, «*» — отдельный токен", () => {
    expect(parseArgsTemplate("status *")).toEqual(["status", "*"]);
    expect(parseArgsTemplate("   ")).toEqual([]);
  });

  test("кавычки собирают один токен с пробелами", () => {
    expect(parseArgsTemplate('--config "C:\\Program Files\\app\\cfg.json"')).toEqual([
      "--config",
      "C:\\Program Files\\app\\cfg.json",
    ]);
  });

  test("formatArgsTemplate возвращает кавычки токенам с пробелами", () => {
    expect(formatArgsTemplate(["status", "*"])).toBe("status *");
    expect(formatArgsTemplate(["--config", "C:\\Program Files\\a.json"])).toBe('--config "C:\\Program Files\\a.json"');
    expect(formatArgsTemplate([])).toBe("");
  });
});

describe("редактор белого списка", () => {
  test("пустой список — призыв к действию, invoke не вызывается", () => {
    const host = doc.createElement("div");
    const invoke = vi.fn();
    const controller = createAllowlistController({ host, entries: [], invoke });
    controller.render();
    expect(host.querySelector(".allow-empty")).not.toBeNull();
    expect(invoke).not.toHaveBeenCalled();
  });

  test("записи из конфига рендерятся в поля редактирования", () => {
    const host = doc.createElement("div");
    const controller = createAllowlistController({
      host,
      entries: [GIT_ENTRY],
      invoke: vi.fn().mockResolvedValue(null),
    });
    controller.render();
    const rows = host.querySelectorAll(".allow-row");
    expect(rows).toHaveLength(1);
    expect(host.querySelector("[data-exe-input]").value).toBe(GIT_ENTRY.exe);
    expect(host.querySelector("[data-args-input]").value).toBe("status *");
  });

  test("добавление валидной записи сохраняет список целиком и сразу", async () => {
    const invoke = vi.fn().mockResolvedValue(null);
    const host = doc.createElement("div");
    const controller = createAllowlistController({ host, entries: [GIT_ENTRY], invoke });
    const ok = await controller.add({ exe: "C:\\Windows\\System32\\where.exe", args: ["*"] });
    expect(ok).toBe(true);
    expect(invoke).toHaveBeenCalledWith("set_command_allowlist", {
      allowlist: [GIT_ENTRY, { exe: "C:\\Windows\\System32\\where.exe", args: ["*"] }],
    });
    expect(host.querySelectorAll(".allow-row")).toHaveLength(2);
  });

  test("невалидная запись отклоняется без сохранения и сообщает ошибку", async () => {
    const invoke = vi.fn().mockResolvedValue(null);
    const host = doc.createElement("div");
    const errors = [];
    const controller = createAllowlistController({
      host,
      entries: [],
      invoke,
      onValidationError: (message) => errors.push(message),
    });
    const ok = await controller.add({ exe: "where.exe", args: [] });
    expect(ok).toBe(false);
    expect(invoke).not.toHaveBeenCalled();
    expect(errors).toHaveLength(1);
  });

  test("ошибка записи откатывает список к последнему сохранённому", async () => {
    const invoke = vi.fn().mockRejectedValue("запись не удалась");
    const host = doc.createElement("div");
    const saveErrors = [];
    const controller = createAllowlistController({
      host,
      entries: [GIT_ENTRY],
      invoke,
      onSaveError: (error) => saveErrors.push(error),
    });
    controller.render();
    const ok = await controller.add({ exe: "C:\\b\\b.exe", args: [] });
    expect(ok).toBe(false);
    expect(controller.getEntries()).toEqual([GIT_ENTRY]);
    expect(host.querySelectorAll(".allow-row")).toHaveLength(1);
    expect(saveErrors).toHaveLength(1);
  });

  test("правка поля: невалидное значение блокирует сохранение, валидное — пишет сразу", async () => {
    const invoke = vi.fn().mockResolvedValue(null);
    const host = doc.createElement("div");
    const errors = [];
    const controller = createAllowlistController({
      host,
      entries: [{ exe: "C:\\a\\a.exe", args: [] }],
      invoke,
      onValidationError: (message) => errors.push(message),
    });
    controller.render();

    const exeInput = host.querySelector("[data-exe-input]");
    exeInput.value = "b.exe";
    exeInput.dispatchEvent(new Event("change"));
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(errors.length).toBe(1);
    expect(invoke).not.toHaveBeenCalled();

    exeInput.value = "C:\\b\\b.exe";
    exeInput.dispatchEvent(new Event("change"));
    await vi.waitFor(() => expect(invoke).toHaveBeenCalledTimes(1));
    expect(controller.getEntries()).toEqual([{ exe: "C:\\b\\b.exe", args: [] }]);
  });

  test("удаление записи сохраняет список без неё", async () => {
    const invoke = vi.fn().mockResolvedValue(null);
    const host = doc.createElement("div");
    const controller = createAllowlistController({
      host,
      entries: [GIT_ENTRY, { exe: "C:\\b\\b.exe", args: ["*"] }],
      invoke,
    });
    controller.render();
    host.querySelector(".allow-row button").click();
    await vi.waitFor(() => {
      expect(invoke).toHaveBeenCalledTimes(1);
      expect(host.querySelectorAll(".allow-row")).toHaveLength(1);
    });
    expect(invoke).toHaveBeenCalledWith("set_command_allowlist", {
      allowlist: [{ exe: "C:\\b\\b.exe", args: ["*"] }],
    });
  });

  test("записи из конфига с нестрогими полями нормализуются: нет exe — отбрасывается, кривые args — []", () => {
    const host = doc.createElement("div");
    const controller = createAllowlistController({
      host,
      entries: [
        { exe: "C:\\a\\a.exe", args: "не массив" },
        { args: ["x"] },
        "мусор",
      ],
      invoke: vi.fn().mockResolvedValue(null),
    });
    controller.render();
    expect(controller.getEntries()).toEqual([{ exe: "C:\\a\\a.exe", args: [] }]);
  });
});
