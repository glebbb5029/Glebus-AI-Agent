import { defineConfig } from "vite";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = dirname(fileURLToPath(import.meta.url));

// Мультистраничная сборка: Хаб, оверлей персонажа и пузырь чата.
export default defineConfig({
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    watch: {
      ignored: ["**/src-tauri/**"],
    },
  },
  build: {
    target: "chrome105",
    minify: "esbuild",
    sourcemap: false,
    rollupOptions: {
      input: {
        hub: resolve(root, "hub.html"),
        overlay: resolve(root, "overlay.html"),
        chat: resolve(root, "chat.html"),
      },
    },
  },
});
