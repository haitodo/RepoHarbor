import { defineConfig } from "vite";
import { sveltekit } from "@sveltejs/kit/vite";
import adapter from "@sveltejs/adapter-static";
import { vitePreprocess } from "@sveltejs/vite-plugin-svelte";

// @ts-expect-error process is a nodejs global
const host = process.env.TAURI_DEV_HOST;

/**
 * PascalCase / camelCase を kebab-case に変換するヘルパー
 * 例: RefreshCw -> refresh-cw, FolderPlus -> folder-plus, CheckCircle2 -> check-circle-2, Trash2 -> trash-2
 * @param {string} str
 * @returns {string}
 */
function toKebabCase(str) {
  return str
    .replace(/([a-z])([A-Z0-9])/g, "$1-$2")
    .replace(/([0-9])([a-zA-Z])/g, "$1-$2")
    .replace(/([A-Z])([A-Z][a-z])/g, "$1-$2")
    .toLowerCase();
}

/**
 * @lucide/svelte のバレルインポートを個別アイコンへの直接インポートに変換する Vite プラグイン
 * 全1500+アイコンの読み込み・トランスパイルを防ぎ、ビルド時間とメモリ消費を劇的に改善する
 * @returns {import('vite').Plugin}
 */
function optimizeLucideImports() {
  return {
    name: "vite-plugin-optimize-lucide-svelte",
    enforce: "pre",
    transform(code, id) {
      if (
        !id.includes("node_modules") &&
        (id.endsWith(".svelte") || id.endsWith(".ts") || id.endsWith(".js"))
      ) {
        if (code.includes("@lucide/svelte")) {
          const transformed = code.replace(
            /import\s*\{([^}]+)\}\s*from\s*['"]@lucide\/svelte['"];?/g,
            (_match, imports) => {
              /** @type {string[]} */
              const items = imports
                .split(",")
                .map((/** @type {string} */ s) => s.trim())
                .filter(Boolean);
              return items
                .map((/** @type {string} */ item) => {
                  const [orig, alias] = item.split(/\s+as\s+/).map((/** @type {string} */ s) => s.trim());
                  const localName = alias || orig;
                  const kebab = toKebabCase(orig);
                  return `import ${localName} from '@lucide/svelte/icons/${kebab}';`;
                })
                .join("\n");
            }
          );
          if (transformed !== code) {
            return { code: transformed, map: null };
          }
        }
      }
      return null;
    },
  };
}

// https://vite.dev/config/
export default defineConfig(async () => ({
  plugins: [
    optimizeLucideImports(),
    await sveltekit({
      preprocess: vitePreprocess(),
      adapter: adapter({
        fallback: "index.html",
      }),
    }),
  ],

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
