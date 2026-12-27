import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

export default defineConfig({
  plugins: [react(), tailwindcss()],
  clearScreen: false,
  build: {
    rolldownOptions: {
      output: {
        codeSplitting: {
          // Keep the editing engine cacheable and behind the existing lazy editor.
          groups: [{ name: "prosemirror", test: /[\\/]node_modules[\\/]prosemirror-/ }]
        }
      }
    }
  },
  server: {
    strictPort: true,
    host: "127.0.0.1",
    port: 1420
  },
  envPrefix: ["VITE_", "TAURI_"]
});

