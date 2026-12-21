// SPDX-License-Identifier: GPL-3.0-or-later
/// <reference types="vitest/config" />
import { defineConfig } from "vite";
import { configDefaults } from "vitest/config";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import { sentryVitePlugin } from "@sentry/vite-plugin";
import path from "path";

const host = process.env.TAURI_DEV_HOST;

// https://vitejs.dev/config/
export default defineConfig(async () => {
  const sentry_org = process.env.SENTRY_ORG;
  const sentry_project = process.env.SENTRY_PROJECT;
  const sentry_auth_token = process.env.SENTRY_AUTH_TOKEN;
  const upload_sourcemaps =
    process.env.NODE_ENV === "production" &&
    Boolean(sentry_org && sentry_project && sentry_auth_token);

  return {
    define: {
      __APP_VERSION__: JSON.stringify(
        process.env.npm_package_version ?? "0.1.0",
      ),
    },
    build: {
      // Source maps never ship in the app. A release build with a Sentry
      // token emits hidden maps, uploads them and deletes them before
      // Tauri embeds dist/ (filesToDeleteAfterUpload below).
      sourcemap: upload_sourcemaps ? "hidden" : false,
      // Split heavy libraries into their own chunks so the entry bundle stays
      // under the 500KB warning threshold and updates touching only app code
      // don't invalidate the vendor cache. (Vite 8 bundles with Rolldown:
      // `rolldownOptions` + `codeSplitting.groups` replace the old
      // `rollupOptions` + `manualChunks` function.)
      rolldownOptions: {
        output: {
          // Manual chunking pitfall: a loose `id.includes("/react")` match
          // pulled in @tanstack/react-virtual etc., creating a circular
          // dependency between vendor-react and vendor-ui (each chunk
          // imported from the other). At runtime the import-init order is
          // unresolvable, React was undefined when createRoot ran, and the
          // app rendered to a blank screen on the macOS bundle. v1.1.1 ship
          // -breaker — see KER-M82.
          //
          // Lesson: only manually chunk libraries that have NO ingoing edges
          // from other vendor code. Sentry (large, leaf node) and Tauri
          // (well-scoped, no React deps) are safe. Anything React-adjacent
          // or UI is too tangled to hand-split — let the bundler decide.
          codeSplitting: {
            groups: [
              { name: "vendor-sentry", test: /node_modules[\\/]@sentry[\\/]/ },
              {
                name: "vendor-tauri",
                test: /node_modules[\\/]@tauri-apps[\\/]/,
              },
            ],
          },
        },
      },
    },
    plugins: [
      react(),
      tailwindcss(),
      // Conditionally enable the Sentry plugin so dev / non-Sentry builds
      // don't fail when SENTRY_AUTH_TOKEN is unset.
      upload_sourcemaps &&
        sentryVitePlugin({
          org: sentry_org,
          project: sentry_project,
          authToken: sentry_auth_token,
          telemetry: false,
          sourcemaps: { filesToDeleteAfterUpload: ["./dist/**/*.map"] },
        }),
    ].filter(Boolean),
    test: {
      // Claude Code keeps agent worktrees (full repo copies) in .claude/.
      exclude: [...configDefaults.exclude, ".claude/**"],
    },
    resolve: {
      alias: {
        "@": path.resolve(import.meta.dirname, "./src"),
      },
    },

    // Vite options tailored for Tauri development and only applied in `tauri dev` or `tauri build`
    //
    // 1. prevent vite from obscuring rust errors
    clearScreen: false,
    // 2. tauri expects a fixed port, fail if that port is not available
    server: {
      port: 1420,
      strictPort: true,
      host: host || false,
      hmr: host
        ? {
            protocol: "ws",
            host,
            port: 1421,
          }
        : undefined,
      watch: {
        // 3. tell vite to ignore watching `src-tauri`
        ignored: ["**/src-tauri/**"],
      },
    },
  };
});
