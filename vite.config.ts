import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
// @ts-expect-error type error without @types/node package
import process from "node:process";
// @ts-expect-error type error without @types/node package
import { execSync } from "node:child_process";
const host = process.env.TAURI_DEV_HOST;

/** The commit this build is made from, with "+" when the tree has changes not committed; "" without git. */
function buildCommit(): string {
  const git = (args: string): string =>
    execSync(`git ${args}`, { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"], env: { ...process.env, GIT_OPTIONAL_LOCKS: "0" } }).trim();
  try {
    const hash = git("rev-parse --short=7 HEAD");
    return git("status --porcelain") ? `${hash}+` : hash;
  } catch {
    return "";
  }
}

// https://vite.dev/config/
export default defineConfig(() => ({
  plugins: [react()],
  // Shown next to the version in the status bar: builds between releases share the version.
  define: { __BUILD_COMMIT__: JSON.stringify(buildCommit()) },

  // Vite options tailored for Tauri development and only applied in `tauri dev` or `tauri build`
  //
  // 1. prevent Vite from obscuring rust errors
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
      // 3. tell Vite to ignore watching `src-tauri`
      ignored: ["**/src-tauri/**"],
    },
  },
}));
