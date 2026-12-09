import { defineConfig } from "vite";
import { resolve } from "path";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import pkg from "./package.json" with { type: "json" };
import { chunkOf } from "./vite.chunks";

export default defineConfig({
  plugins: [react(), tailwindcss()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
  },
  envPrefix: ["VITE_", "TAURI_"],
  // Inject the version from package.json at build time so consumers (webqa
  // mock, any future frontend-only surface) don't have to hardcode it. The
  // real Tauri app already reads the version from the backend via the
  // `current_version` command; this is the fallback for non-Tauri builds.
  define: {
    __APP_VERSION__: JSON.stringify(pkg.version),
  },
  build: {
    target: ["es2021", "chrome100", "safari13"],
    minify: !process.env.TAURI_DEBUG ? "esbuild" : false,
    sourcemap: !!process.env.TAURI_DEBUG,
    rollupOptions: {
      input: {
        // Main React app.
        main: resolve(__dirname, "index.html"),
        // Standalone Rust-owned secure prompt surface (no React).
        secure: resolve(__dirname, "secure.html"),
      },
      output: {
        manualChunks: chunkOf,
      },
      // Two chunks that import each other load in an order nobody chose: on
      // Windows the vendor chunks did (see vite.chunks.ts) and the app opened
      // as a blank window. Rollup only warns about it; here it stops the build.
      onwarn(warning, warn) {
        if (warning.code === "CIRCULAR_CHUNK") {
          throw new Error(`${warning.message} (refused: chunks that import each other)`);
        }
        warn(warning);
      },
    },
  },
  test: {
    environment: "jsdom",
    globals: true,
    setupFiles: ["src/test/setup.ts"],
  },
});
