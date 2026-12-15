import { afterEach, describe, expect, it } from "vitest";
import { DICT, applyDomTranslations, getLang, normalizeLang, setLang, t } from "../src/js/i18n.js";

describe("i18n localization", () => {
  afterEach(() => {
    setLang("en");
  });

  it("defaults to English and normalizes language codes", () => {
    expect(normalizeLang(undefined)).toBe("en");
    expect(normalizeLang("")).toBe("en");
    expect(normalizeLang("en")).toBe("en");
    expect(normalizeLang("fr")).toBe("en");
    expect(normalizeLang("ru")).toBe("ru");
    expect(normalizeLang("ru-RU")).toBe("ru");
    expect(getLang()).toBe("en");
  });

  it("keeps full key parity between English and Russian dictionaries", () => {
    const enKeys = Object.keys(DICT.en).sort();
    const ruKeys = Object.keys(DICT.ru).sort();
    expect(ruKeys).toEqual(enKeys);
  });

  it("interpolates placeholders and switches active language", () => {
    expect(t("agents.count", { n: 3 })).toBe("Agents: 3");
    setLang("ru");
    expect(getLang()).toBe("ru");
    expect(t("agents.count", { n: 3 })).toBe("Агентов: 3");
    expect(t("perm.card.allow_always")).toBe("Разрешить всегда");
  });

  it("updates DOM elements with data-i18n attributes", () => {
    const root = document.createElement("div");
    root.innerHTML = `<button data-i18n="btn.save" data-i18n-title="btn.save"></button><input data-i18n-placeholder="chat.new_dialog" />`;
    applyDomTranslations(root, "en");
    expect(root.querySelector("button").textContent).toBe("Save");
    expect(root.querySelector("input").placeholder).toBe("New dialog");

    applyDomTranslations(root, "ru");
    expect(root.querySelector("button").textContent).toBe("Сохранить");
    expect(root.querySelector("input").placeholder).toBe("Новый диалог");
  });
});
