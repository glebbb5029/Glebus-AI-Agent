/**
 * Адреса поддержки — эталон OD-1, меняются только вместе со спецификацией.
 * Строка на карточке и строка, уходящая в буфер обмена, обязаны совпадать
 * посимвольно: копируется wallet.address, а не производное значение.
 */
export const SUPPORT_WALLETS = Object.freeze([
  { id: "evm", label: "EVM", address: "0x250bb0ae3d85418e7d80cb2bfdc75c215eba953b" },
  { id: "solana", label: "Solana", address: "9qLDu73LfcgjLnk36q7m6HUUGKWy1eDaaYkeL2FcLCJn" },
  {
    id: "bitcoin",
    label: "Bitcoin",
    address: "bc1pvwwrjjfc6pkr8adnrgd7462yy4ky87w9jujv3yjlnjvn2nngqaqqj5ee9e",
  },
]);

// Локальные SVG в стиле иконок меню rail: обводка 1.8, скруглённые концы.
const WALLET_ICONS = {
  evm: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 3.5 18.5 12 12 20.5 5.5 12 12 3.5Z"/><path d="M5.5 12h13"/><path d="M12 3.5v17"/></svg>`,
  solana: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M7.5 5.5H19l-2.5 3.2H5l2.5-3.2Z"/><path d="M16.5 10.4H5L2.9 13.6h11.6l2-3.2Z"/><path d="M7.5 15.3H19l-2.5 3.2H5l2.5-3.2Z"/></svg>`,
  bitcoin: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="8.6"/><path d="M9.6 7.6h3.6a2.2 2.2 0 0 1 0 4.4H9.6Zm0 4.4h4.1a2.2 2.2 0 0 1 0 4.4H9.6Z"/><path d="M9.6 7.6v8.8"/><path d="M11.2 5.4v2.2M13.6 5.4v2.2M11.2 16.4v2.2M13.6 16.4v2.2"/></svg>`,
};

/**
 * Карточка сети: настоящий <button>, поэтому Enter и Space активируют её
 * сами (нативная клавиатурная семантика), клик — мышью. Оба пути вызывают
 * onCopy(wallet) и копируют ровно показанную строку.
 */
export function createSupportCard(wallet, { onCopy } = {}) {
  const card = document.createElement("button");
  card.type = "button";
  card.className = "support-card";
  card.dataset.wallet = wallet.id;
  card.title = `Скопировать адрес ${wallet.label}`;
  card.innerHTML = `
    <span class="support-icon">${WALLET_ICONS[wallet.id] || ""}</span>
    <span class="support-meta">
      <span class="support-label">${wallet.label}</span>
      <code class="support-address">${wallet.address}</code>
    </span>`;
  card.addEventListener("click", () => onCopy?.(wallet));
  return card;
}

export function renderSupportCards(host, { onCopy } = {}) {
  if (!host) return;
  const fragment = document.createDocumentFragment();
  for (const wallet of SUPPORT_WALLETS) {
    fragment.appendChild(createSupportCard(wallet, { onCopy }));
  }
  host.replaceChildren(fragment);
}
