import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import { VitePWA } from "vite-plugin-pwa";

// The Studio is served by drixd at "/". During development, `npm run dev` proxies
// the API to a local server (DRIX_API, default http://127.0.0.1:7070).
const api = process.env.DRIX_API ?? "http://127.0.0.1:7070";

export default defineConfig({
  plugins: [
    react(),
    VitePWA({
      registerType: "autoUpdate",
      injectRegister: "auto",
      includeAssets: ["favicon.svg", "apple-touch-icon.png"],
      manifest: {
        name: "Drix DB",
        short_name: "Drix",
        description: "Manage your DrixDB databases: tables, SQL, security and realtime.",
        theme_color: "#09090b",
        background_color: "#09090b",
        display: "standalone",
        orientation: "any",
        start_url: "/",
        scope: "/",
        icons: [
          { src: "icon-192.png", sizes: "192x192", type: "image/png" },
          { src: "icon-512.png", sizes: "512x512", type: "image/png" },
          { src: "maskable-512.png", sizes: "512x512", type: "image/png", purpose: "maskable" },
        ],
      },
      workbox: {
        navigateFallback: "/index.html",
        navigateFallbackDenylist: [/^\/v1\//],
        globPatterns: ["**/*.{js,css,html,svg,png,woff2}"],
        maximumFileSizeToCacheInBytes: 4 * 1024 * 1024,
      },
    }),
  ],
  server: {
    port: 5173,
    proxy: { "/v1": { target: api, ws: true, changeOrigin: true } },
  },
  build: {
    target: "es2021",
    chunkSizeWarningLimit: 1500,
    rollupOptions: {
      output: {
        manualChunks: {
          codemirror: ["@codemirror/state", "@codemirror/view", "@codemirror/lang-sql", "@codemirror/autocomplete", "@codemirror/commands", "@codemirror/language", "@codemirror/search"],
          flow: ["@xyflow/react"],
          react: ["react", "react-dom", "react-router-dom", "@tanstack/react-query"],
        },
      },
    },
  },
});
