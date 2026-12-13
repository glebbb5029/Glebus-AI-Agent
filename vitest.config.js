import { defineConfig } from "vitest/config";

// Тесты хаба: DOM-среда jsdom, файлы из tests/.
export default defineConfig({
  test: {
    environment: "jsdom",
    include: ["tests/**/*.test.js"],
  },
});
