import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import path from "node:path";

const gatewayTarget = process.env.PRAXIS_WEB_GATEWAY ?? "http://127.0.0.1:3847";

export default defineConfig({
  plugins: [react(), tailwindcss()],
  resolve: {
    alias: {
      "@": path.resolve(__dirname, "src"),
    },
  },
  server: {
    host: "127.0.0.1",
    port: 5173,
    proxy: {
      "/api": {
        target: gatewayTarget,
        changeOrigin: false,
      },
      "/ws": {
        target: gatewayTarget.replace(/^http/, "ws"),
        ws: true,
        changeOrigin: false,
      },
      "/healthz": {
        target: gatewayTarget,
        changeOrigin: false,
      },
    },
  },
  build: {
    outDir: "dist",
    emptyOutDir: true,
    sourcemap: false,
    rollupOptions: {
      output: {
        manualChunks: {
          react: ["react", "react-dom", "zustand", "@tanstack/react-query", "@tanstack/react-virtual"],
          markdown: ["react-markdown", "remark-gfm", "remark-math", "rehype-katex", "katex", "highlight.js"],
          mermaid: ["mermaid"],
          codemirror: [
            "@uiw/react-codemirror",
            "@codemirror/lang-javascript",
            "@codemirror/lang-python",
            "@codemirror/lang-rust",
            "@codemirror/lang-json",
            "@codemirror/lang-markdown",
            "@codemirror/lang-css",
            "@codemirror/lang-html",
            "@codemirror/theme-one-dark",
          ],
        },
      },
    },
  },
});
