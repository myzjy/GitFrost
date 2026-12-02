import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// Tauri needs a fixed port and no screen clearing, otherwise Vite wipes out cargo's output
export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    watch: {
      ignored: ["**/src-tauri/**", "**/crates/**", "**/target/**"],
    },
  },
  envPrefix: ["VITE_", "TAURI_ENV_"],
  build: {
    // Baseline for Tauri WebView2 / WKWebView / WebKitGTK
    target: "chrome105",
    minify: "esbuild",
    sourcemap: true,
  },
});
