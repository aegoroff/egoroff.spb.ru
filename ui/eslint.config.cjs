const js = require("@eslint/js");
const { defineConfig } = require("eslint/config");
const globals = require("globals");
const tseslint = require("typescript-eslint");
const pluginVue = require("eslint-plugin-vue");

module.exports = defineConfig(
  {
    files: ["**/*.{js,mjs,cjs,ts,mts,cts,vue}"],
    extends: [js.configs.recommended]
  },
  {
    files: ["**/*.{ts,mts,cts,vue}"],
    extends: [tseslint.configs.recommended]
  },
  {
    files: ["src/**/*.{js,mjs,ts,mts,vue}"],
    ignores: ["**/*.test.ts"],
    languageOptions: {
      globals: globals.browser
    }
  },
  {
    files: ["**/*.cjs"],
    languageOptions: {
      globals: globals.node
    }
  },
  ...pluginVue.configs["flat/essential"],
  {
    files: ["**/*.vue"],
    languageOptions: {
      parserOptions: {
        parser: tseslint.parser
      }
    }
  },
  {
    ignores: ["**/dist/**", "**/node_modules/**"]
  }
);
