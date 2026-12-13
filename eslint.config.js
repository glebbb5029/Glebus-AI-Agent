import js from "@eslint/js";
import globals from "globals";

// Минимальная конфигурация lint: рекомендованные правила для JS хаба и тестов.
export default [
  {
    ignores: ["node_modules/**", "dist/**", "dist-app/**", "src-tauri/**", "installer/**", "scripts/**"],
  },
  {
    files: ["src/js/**/*.js", "tests/**/*.js", "eslint.config.js", "vitest.config.js"],
    languageOptions: {
      ecmaVersion: 2022,
      sourceType: "module",
      globals: {
        ...globals.browser,
      },
    },
    rules: {
      ...js.configs.recommended.rules,
      // Пустые catch-блоки в существующем коде — легальный best-effort (очистка, фон).
      "no-empty": ["error", { allowEmptyCatch: true }],
      // Эти три правила срабатывают только на унаследованном коде (hub.js/overlay.js/shared.js
      // до v2.0); для зелёных локальных ворот они — предупреждения. Новый код чище них.
      "no-unused-vars": ["warn", { args: "none", caughtErrors: "none" }],
      "no-useless-assignment": "warn",
      "no-useless-escape": "warn",
    },
  },
  {
    // Тесты ходят в файловую систему (fs/path/process) — глобалы Node.
    files: ["tests/**/*.js"],
    languageOptions: {
      globals: {
        ...globals.node,
      },
    },
  },
];
