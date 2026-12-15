import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { JSDOM } from "jsdom";
import { describe, expect, test } from "vitest";

import { HIDE_SAVE_TABS, TAB_META } from "../src/js/tabs.js";

// vitest запускается из корня репозитория; импорт-мета-URL у него без file-схемы.
const html = readFileSync(resolve(process.cwd(), "hub.html"), "utf8");
const dom = new JSDOM(html);
const doc = dom.window.document;

function railButtons() {
  return [...doc.querySelectorAll("nav.rail .rail-btn")];
}

describe("навигация хаба", () => {
  test("основная группа: Запуск → Агенты → Диалоги → Редактор → Персонализация → Настройки → Поддержать проект", () => {
    const tabs = railButtons().filter((b) => b.dataset.tab).map((b) => b.dataset.tab);
    expect(tabs).toEqual(["launch", "agents", "dialogs", "editor", "appearance", "settings", "support"]);
  });

  test("после rail-spacer — только «Выход», без data-tab", () => {
    const rail = doc.querySelector("nav.rail");
    const spacer = rail.querySelector(".rail-spacer");
    const after = [];
    for (let node = spacer.nextElementSibling; node; node = node.nextElementSibling) {
      after.push(node);
    }
    expect(after).toHaveLength(1);
    expect(after[0].id).toBe("exitBtn");
    expect(after[0].dataset.tab).toBeUndefined();
  });

  test("exitBtn в документе один", () => {
    expect(doc.querySelectorAll("#exitBtn")).toHaveLength(1);
  });

  test("вкладки разметки и TAB_META совпадают как множества", () => {
    const tabs = railButtons().filter((b) => b.dataset.tab).map((b) => b.dataset.tab);
    expect(new Set(tabs)).toEqual(new Set(Object.keys(TAB_META)));
  });

  test("вкладке «Support project» соответствуют кнопка, панель и запись TAB_META", () => {
    const button = doc.querySelector('.rail-btn[data-tab="support"]');
    expect(button).not.toBeNull();
    expect(button.textContent.trim()).toBe("Support project");
    const panel = doc.querySelector('[data-panel="support"]');
    expect(panel).not.toBeNull();
    expect(TAB_META.support[0]).toBe("Support project");
    expect(TAB_META.support[1]).toBe("");
    expect(doc.querySelector("#grumpyMode")).toBeNull();
    expect(doc.querySelector("#contextWindow")).not.toBeNull();
    expect(doc.querySelector("#contextLimit")).toBeNull();
  });

  test("панель настроек содержит язык, права и белый список, а хвосты буфера обмена удалены", () => {
    const panel = doc.querySelector('[data-panel="settings"]');
    expect(panel.querySelector("#languageSelect")).not.toBeNull();
    expect(panel.querySelector("#toolPermAgent")).not.toBeNull();
    expect(panel.querySelector("#toolPermRows")).not.toBeNull();
    expect(panel.querySelector("#allowlistRows")).not.toBeNull();
    expect(panel.querySelector("#newAllowExe")).not.toBeNull();
    expect(panel.querySelector("#addAllowBtn")).not.toBeNull();
    expect(doc.querySelector("#privacyCard")).toBeNull();
    expect(doc.querySelector("#privacyModal")).toBeNull();
    expect(doc.querySelector("#clipboardToggle")).toBeNull();
  });

  test("кнопка «Сохранить» скрыта на настройках и поддержке, видима на остальных вкладках", () => {
    expect(HIDE_SAVE_TABS.has("settings")).toBe(true);
    expect(HIDE_SAVE_TABS.has("support")).toBe(true);
    expect(HIDE_SAVE_TABS.has("agents")).toBe(false);
    expect(HIDE_SAVE_TABS.has("editor")).toBe(false);
  });
});
