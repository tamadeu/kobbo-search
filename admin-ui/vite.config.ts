import path from "node:path"
import tailwindcss from "@tailwindcss/vite"
import react from "@vitejs/plugin-react"
import { defineConfig } from "vite"

// O app é servido pelo binário Rust em /admin (rust-embed de admin-ui/dist).
export default defineConfig({
  base: "/admin/",
  plugins: [react(), tailwindcss()],
  resolve: { alias: { "@": path.resolve(__dirname, "./src") } },
  server: {
    // em desenvolvimento: KOBBO_URL=http://localhost:8080 npm run dev
    proxy: { "/admin/api": process.env.KOBBO_URL ?? "http://localhost:8080" },
  },
  build: { chunkSizeWarningLimit: 900 },
})
