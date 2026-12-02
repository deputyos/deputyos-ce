// SPDX-License-Identifier: Apache-2.0
import { createRequire } from "node:module";
import { dirname, join } from "node:path";
import { defineConfig, type Plugin } from "vite";
import vue from "@vitejs/plugin-vue";
import { mockChatApi } from "./mock/api.ts";

// KaTeX's stylesheet lists every font as woff2, woff and ttf. Every browser
// that runs this app reads woff2, so the other two are dropped to keep the
// wizard binary (which embeds the build) small.
function katexWoff2Only(): Plugin {
  return {
    name: "deputyos-katex-woff2-only",
    enforce: "pre",
    transform(code, id) {
      if (!/katex[\\/]dist[\\/]katex(\.min)?\.css/.test(id)) return;
      return code.replace(/,\s*url\([^)]*\.(?:woff|ttf)\)\s*format\("(?:woff|truetype)"\)/g, "");
    },
  };
}

// Mermaid depends on an older KaTeX; give it ours so only one copy ships.
const uiDir = dirname(createRequire(import.meta.url).resolve("@deputyos-ce/ui/tailwind-preset"));
const katexDir = dirname(createRequire(import.meta.url).resolve("katex/package.json"));

// Served by ce-wizard (the guest binary deputywizard) at /chat; the build is
// embedded into its binary.
// `npm run dev` and `npm run preview` answer the API from ./mock.
export default defineConfig({
  base: "/chat/",
  plugins: [vue(), katexWoff2Only(), mockChatApi()],
  clearScreen: false,
  resolve: {
    alias: [
      { find: /^katex$/, replacement: join(katexDir, "dist/katex.mjs") },
      // Import design-system components one by one: the package index pulls in
      // every component, which would all land in the first download.
      { find: /^@deputyos-ce\/ui\/src\//, replacement: join(uiDir, "src/") },
    ],
  },
  worker: { format: "es" },
  server: { port: 4180, strictPort: true },
  preview: { port: 4180, strictPort: true },
  build: {
    target: "es2022",
    outDir: "../../crates/ce-wizard/chat-dist",
    emptyOutDir: true,
    sourcemap: false,
    // Mermaid and the PDF reader are large but only load when needed.
    chunkSizeWarningLimit: 1500,
    assetsInlineLimit: 0,
  },
});
