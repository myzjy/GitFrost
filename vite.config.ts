import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// Tauri 要求固定端口 + 不清屏，否则 cargo 的报错会被 Vite 冲掉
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
    // Tauri WebView2 / WKWebView / WebKitGTK 的基线
    target: "chrome105",
    minify: "esbuild",
    sourcemap: true,
  },
});
