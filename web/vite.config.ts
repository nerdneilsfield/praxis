import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import path from "node:path";

const gatewayTarget = process.env.PRAXIS_WEB_GATEWAY ?? "http://127.0.0.1:3847";

export default defineConfig({
  plugins: [react(), tailwindcss()],
  resolve: {
    alias: {
      "@": path.resolve(import.meta.dirname, "src"),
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
    // Keep frequently reused libraries cacheable across application-only updates.
    rolldownOptions: {
      output: {
        codeSplitting: {
          groups: [
            { name: "vendor-react", test: /node_modules[\\/](react|react-dom|scheduler)[\\/]/ },
            { name: "vendor-markdown", test: /node_modules[\\/](react-markdown|remark-gfm|remark-math)[\\/]/ },
          ],
        },
      },
    },
  },
});
