# Configuration

`snout.jsonc`, validated by `.snout/schema.json` (written by `snout init --write` or `--agent`). Rule `tests` run every time the config loads; a failing example stops snout with a config error.

```jsonc
{
  "elements": {
    // `{name}` captures a path segment; the first matching element owns a file.
    "worker": "src/workers/{name}/**",
    "shared": "src/shared/**",
    "ui-primitive": {
      "path": "src/ui/{name}/**",
      "limits": { "exportedComponents": 1, "fileNameMatchesExport": true }
    }
  },
  "rules": [
    {
      "id": "workers-isolated",
      "kind": "imports",
      "from": "worker",
      "allow": ["shared", "npm:*"],   // files may always import their own element instance
      "forbid": ["npm:lodash", "node:fs"],
      "except": ["src/workers/legacy/**"],
      "why": "Workers deploy independently.",
      "fix": "Move shared code to src/shared.",
      "tests": [{ "file": "src/workers/a/x.ts", "imports": "src/workers/b/y.ts", "ok": false }]
    },
    { "id": "no-cycles", "kind": "cycles" },
    { "id": "layers", "kind": "layers", "order": ["src/ui/**", "src/features/**", "src/domain/**"] },
    { "id": "pkg-entry", "kind": "entrypoint", "element": "packages/core/**", "entry": ["src/index.ts"] },
    { "id": "workers-in-workers", "kind": "placement", "match": { "extends": "BaseWorker" }, "mustBeIn": ["worker"] },
    { "id": "billing-in-billing", "kind": "placement", "match": { "fileName": "*billing*" }, "mustBeIn": ["src/modules/billing/**"] },
    { "id": "folders", "kind": "folders", "in": "src/**", "maxFiles": 30, "bannedNames": ["utils", "helpers"] }
  ],
  "glossary": {
    "terms": {
      "worker": { "means": "A process consuming one queue", "avoid": ["job", "task"], "except": { "identifiers": ["*JobId"] } }
    }
  }
}
```

Selectors in rules: an element name (`worker`), an element with captures that must equal the importer's (`worker:{name}`), `self`, a path glob, `npm:<glob>` for packages (`npm:*` includes scoped ones) or `node:<module>` for built-ins. In path globs `*` stays inside one folder, `**` crosses folders, and brackets are literal (`app/[id]/**`).

Suppress a single finding next to the code, with a reason: `// snout-ignore <rule-id>: <reason>`.

## Inferred rules

Without any configuration, snout looks for conventions in the graph and reports what breaks them. Set each one's severity, or turn it off, under `infer`.

**Severities.** Errors fail `snout sniff` (exit 1). Warnings pass; add `--max-warnings N` to fail on them too. As a rule of thumb, objective problems (declared rules, cycles, undeclared packages) are errors, and judgment calls (copies, new coupling) are warnings.

| Rule | Default | Reports |
|---|---|---|
| `infer/undeclared-dependency` | error | An import of a package the importing `package.json` does not declare. |
| `infer/new-element-edge` | warn, or error when it closes a cycle | A new dependency between two peer element instances (module → module). It is an error when it closes a cycle, unless the same two-way shape already exists in the code (for example, feature routers that register in a central app router), in which case it stays a warning and names the existing pair. With `--diff` it is judged against the base revision, otherwise against the baseline. |
| `infer/duplicate-code` | warn | A top-level function or class that is a near copy of one elsewhere in the same package, or of one a shared package exports, including copies with renamed variables. Families of three or more similar copies (one per webhook, one per provider) count as templates and are skipped, as is generated or minified code. A copy that turns one function or a pair into such a family is reported: the pair is known from the baseline, a single function only from the base revision with `--diff`. |

## Rule kinds

| Kind | Checks |
|---|---|
| `imports` | What files matching `from` may (`allow`) or may not (`forbid`) import. |
| `layers` | Elements listed in `order` import only elements later in the list. |
| `cycles` | No import cycles between files, or between element instances with `"level": "element"`. |
| `entrypoint` | Code outside an element imports it only through its `entry` files. |
| `placement` | Files that match (`extends`, `calls`, `exports`, `imports`, `fileName`) live inside `mustBeIn`. |
| `folders` | Folder size (`maxFiles`) and names (`bannedNames`). |
| element `limits` | Per-file limits inside an element: exported components, exports, lines, file name matching the export. |
| `glossary` | One word per concept: flags identifiers that use an `avoid` word for a defined term. |
