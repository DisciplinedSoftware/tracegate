import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// The UI talks to the backend only. In development the dev server forwards
// /api to it; in production the backend serves the built files itself.
const backend = process.env.TRACEGATE_API ?? "http://127.0.0.1:8787";

export default defineConfig({
  plugins: [react()],
  server: {
    port: 5173,
    proxy: { "/api": backend },
  },
  build: { chunkSizeWarningLimit: 1200 },
});
