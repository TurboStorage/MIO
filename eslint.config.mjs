// Minimal lint gate: the recommended JavaScript and TypeScript rules, plus the two React hook rules that the source's
// existing eslint-disable comments name. No type-aware rules (no tsconfig project graph) and no style rules.
import js from "@eslint/js";
import globals from "globals";
import reactHooks from "eslint-plugin-react-hooks";
import tseslint from "typescript-eslint";

export default tseslint.config(
  {
    ignores: ["node_modules/**", "dist/**", "build/**", "build-out/**", "target*/**", "src-tauri/**", "fuzz/**", "coverage/**"],
  },
  js.configs.recommended,
  ...tseslint.configs.recommended,
  {
    files: ["**/*.{js,mjs,cjs,ts,tsx}"],
    plugins: { "react-hooks": reactHooks },
    languageOptions: {
      globals: { ...globals.browser, ...globals.node },
    },
    rules: {
      "react-hooks/rules-of-hooks": "error",
      // Open: 68 hits. Each effect needs its dependency list reviewed against a running app, because adding a dependency
      // can change when the effect re-runs. Reported as warnings until that review is done.
      "react-hooks/exhaustive-deps": "warn",
      // Open: 23 hits, all in untyped JSON importers (src/import) and the layout test harness. Typing them needs a field
      // type per parser. Reported as warnings until then.
      "@typescript-eslint/no-explicit-any": "warn",
      // A leading underscore marks a deliberately unused parameter or binding. `ignoreRestSiblings` allows `{ key, ...rest }`
      // where the key is dropped on purpose to strip it from the rest object.
      "@typescript-eslint/no-unused-vars": ["error", { argsIgnorePattern: "^_", varsIgnorePattern: "^_", caughtErrorsIgnorePattern: "^_", destructuredArrayIgnorePattern: "^_", ignoreRestSiblings: true }],
    },
  },
);
