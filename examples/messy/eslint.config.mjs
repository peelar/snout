// The closest ESLint setup to snout.jsonc, for comparison: `pnpm install && pnpm eslint`.
import boundaries from "eslint-plugin-boundaries";
import importX from "eslint-plugin-import-x";
import { createTypeScriptImportResolver } from "eslint-import-resolver-typescript";
import tseslint from "typescript-eslint";

export default [
  {
    files: ["**/*.ts"],
    languageOptions: { parser: tseslint.parser },
    plugins: { boundaries, "import-x": importX },
    settings: {
      "import/resolver": { typescript: { project: "apps/*/tsconfig.json" } },
      "import-x/resolver-next": [createTypeScriptImportResolver({ project: "apps/*/tsconfig.json" })],
      "import-x/parsers": { "@typescript-eslint/parser": [".ts"] },
      "boundaries/elements": [
        { type: "module", pattern: "apps/*/src/modules/*", capture: ["app", "module"] },
        { type: "app", pattern: "apps/*", capture: ["app"] },
        { type: "package", pattern: "packages/*", capture: ["package"] },
      ],
    },
    rules: {
      // apps-independent, packages-never-import-apps
      "boundaries/dependencies": [2, {
        default: "allow",
        policies: [
          {
            from: { element: { types: ["app", "module"] } },
            disallow: { to: { element: { types: ["app", "module"], captured: { app: "!{{ from.element.captured.app }}" } } } },
            message: "Apps deploy separately; sharing code goes through a package.",
          },
          {
            from: { element: { type: "package" } },
            disallow: { to: { element: { types: ["app", "module"] } } },
            message: "Dependencies point from apps to packages, never back.",
          },
        ],
      }],
      // errors-entrypoint
      "boundaries/entry-point": [2, {
        default: "allow",
        policies: [
          { target: { element: { type: "package", captured: { package: "errors" } } }, disallow: "**" },
          { target: { element: { type: "package", captured: { package: "errors" } } }, allow: "src/index.ts" },
        ],
      }],
      // no-cycles (files only), infer/undeclared-dependency
      "import-x/no-cycle": 2,
      "import-x/no-extraneous-dependencies": 2,
    },
  },
];
