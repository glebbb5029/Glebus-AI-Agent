import { JSDOM } from "jsdom";
import { describe, expect, test, vi } from "vitest";

import { SUPPORT_WALLETS, createSupportCard, renderSupportCards } from "../src/js/support.js";

// Эталон OD-1: адреса посимвольно из спецификации, включая регистр и контрольную сумму.
const ETALON = {
  evm: "0x250bb0ae3d85418e7d80cb2bfdc75c215eba953b",
  solana: "9qLDu73LfcgjLnk36q7m6HUUGKWy1eDaaYkeL2FcLCJn",
  bitcoin: "bc1pvwwrjjfc6pkr8adnrgd7462yy4ky87w9jujv3yjlnjvn2nngqaqqj5ee9e",
};

const doc = new JSDOM("<!doctype html><body></body>").window.document;

describe("поддержка проекта", () => {
  test("адреса посимвольно равны эталону OD-1", () => {
    expect(SUPPORT_WALLETS.map((w) => [w.id, w.address])).toEqual([
      ["evm", ETALON.evm],
      ["solana", ETALON.solana],
      ["bitcoin", ETALON.bitcoin],
    ]);
  });

  test("на карточке показан ровно тот адрес, который уходит в копирование", () => {
    const host = doc.createElement("div");
    const onCopy = vi.fn();
    renderSupportCards(host, { onCopy });
    const cards = [...host.querySelectorAll(".support-card")];
    expect(cards).toHaveLength(3);
    for (const card of cards) {
      const wallet = SUPPORT_WALLETS.find((w) => w.id === card.dataset.wallet);
      const shown = card.querySelector(".support-address").textContent;
      expect(shown).toBe(wallet.address);
      card.click();
      expect(onCopy).toHaveBeenLastCalledWith(wallet);
      expect(onCopy.mock.lastCall?.[0]?.address).toBe(shown);
    }
  });

  test("карточка — настоящий <button type=button>: Enter и Space активируют её нативно", () => {
    const card = createSupportCard(SUPPORT_WALLETS[0], { onCopy: vi.fn() });
    expect(card.tagName).toBe("BUTTON");
    expect(card.type).toBe("button");
  });

  test("порядок карточек: EVM, Solana, Bitcoin", () => {
    const host = doc.createElement("div");
    renderSupportCards(host, {});
    expect([...host.querySelectorAll(".support-card")].map((c) => c.dataset.wallet)).toEqual([
      "evm",
      "solana",
      "bitcoin",
    ]);
  });

  test("иконки — локальные SVG, без внешних картинок и запросов", () => {
    const host = doc.createElement("div");
    renderSupportCards(host, {});
    const svgs = host.querySelectorAll(".support-icon svg");
    expect(svgs).toHaveLength(3);
    expect(host.querySelectorAll("img")).toHaveLength(0);
  });
});
