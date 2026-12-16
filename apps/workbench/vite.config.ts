import { defineConfig } from "vite-plus";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

// One build serves both hosts: Tauri loads `dist/` and the web deploys it.
// The platform is detected at runtime (see src/api/transport.ts).
export default defineConfig({
  plugins: [react(), tailwindcss()],
  clearScreen: false,
  build: { target: "es2022" },
  worker: { format: "es" },
  lint: {
    plugins: ["react", "typescript", "jsx-a11y", "vitest"],
    categories: { correctness: "error" },
    rules: {
      "react/react-in-jsx-scope": "off",
      "react/jsx-key": "error",
      "react-hooks/rules-of-hooks": "error",
      "jsx-a11y/prefer-tag-over-role": "off",
      "jsx-a11y/no-autofocus": "off",
      "react/set-state-in-effect": "off",
      "react/refs": "off",
      "react/incompatible-library": "off",
      "react/use-memo": "off",
    },
    ignorePatterns: ["dist", "src/wasm/pkg"],
  },
  test: {
    exclude: ["e2e/**", "node_modules/**"],
  },
});
