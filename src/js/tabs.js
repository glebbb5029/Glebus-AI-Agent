import { t } from "./i18n.js";

/**
 * Hub tab metadata: key matches data-tab button in rail and data-panel content section.
 * Default static export is English; getTabMeta(tab, lang) returns localized [title, subtitle].
 */
export const TAB_META = {
  launch: ["Launch", "Start an agent — continue history or start fresh"],
  agents: ["Agents", "Manage agents and their running instances"],
  dialogs: ["Dialogs", "Conversation history and token statistics"],
  editor: ["Agent Editor", "Appearance, emotions, persona, and API connection"],
  appearance: ["Personalization", "Themes, colors, window sizes, and layout"],
  settings: ["Settings", "Language, version, tool permissions, allowlist, and data"],
  support: ["Support project", ""],
};

export function getTabMeta(tab, lang) {
  const titleKey = tab === "editor" ? "tab.editor.title" : `tab.${tab}`;
  return [t(titleKey, {}, lang), t(`tab.${tab}.sub`, {}, lang)];
}

/**
 * Tabs where the header Save button is hidden: Settings saves immediately on change,
 * Support has nothing to save.
 */
export const HIDE_SAVE_TABS = Object.freeze(new Set(["settings", "support"]));
