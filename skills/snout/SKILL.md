---
name: snout
description: Architecture checks for this repo (snout.jsonc). Use after changing which files import which, adding or moving files or folders, or naming a new concept; when deciding or recording a convention (a grilling session, "we never import X from Y"); and when explaining a finding with a diagram.
---

`snout` checks how files relate: imports, placement, folder layout, naming against the glossary, plus conventions inferred from the code itself. Rules live in `snout.jsonc`; accepted existing findings live in `.snout/baseline.json`, so every finding you see is new.

## While coding

Findings come in two severities:

- **error**: CI fails. Fix it, or keep the code and record the exception next to it: `// snout-ignore <rule-id>: <reason>`.
- **warning**: CI passes, but it still needs an answer. Fix it, or say in your reply why this case is fine.

1. After a change that adds imports, files or folders, run `snout sniff --diff --format agent`. On a branch that does not start from the main branch, pass its base: `--diff <base-branch>`.
2. Each finding carries `evidence`, `why` and `fix`. Apply the `fix`, then re-run until no errors remain and every warning is fixed or answered.
3. If hooks are installed, errors in what you just changed arrive right after each edit or shell command, and everything else arrives at the end of your turn. Handle them the same way.
4. A `snout-ignore` needs a reason; snout warns about ignores without one or that no longer match anything.
5. Accepting findings is the user's decision. Run `snout sniff --update-baseline` only when the user asks.

### What the inferred findings mean (`infer/*`)

- `infer/undeclared-dependency` (error): add the package to the importing `package.json`, or use a declared dependency.
- `infer/new-element-edge`:
  - **error** when the new dependency closes a cycle between modules: break the cycle by moving the shared piece into a module both can import. When the same two-way shape already exists (the message names the pair), it is a warning: follow the existing pattern, or say why not.
  - **warning** otherwise: two modules that never depended on each other now do. If that's wrong, route through a shared element. If it's intended, tell the user; they can allow it in an `imports` rule.
- `infer/duplicate-code` (warning): you re-implemented something that exists. Import the original, including one exported by a shared package, or extract a shared version. When both copies are already in use, say why they must differ.

## Recording a convention

When the user states a structural rule, or a grilling session settles one:

1. Express it as a rule in `snout.jsonc` (schema: `.snout/schema.json`; kinds: `imports`, `layers`, `cycles`, `entrypoint`, `placement`, `folders`, element `limits`, `glossary` terms). Fill `why` with the user's reason, `fix` with the concrete alternative, and `decided` with where it was decided.
2. For `imports`, `layers` and `entrypoint` rules, add `tests`: one `ok: true` and one `ok: false` example (`file` plus `imports`). snout checks them every time it loads the config and stops with an error if one fails.
3. Run `snout sniff --no-baseline --rule <id>` and show the user how many existing files it flags before keeping it. They choose: fix those files, or run `snout sniff --update-baseline` to accept them.

For a new project, `snout init` proposes elements and rules with the numbers behind each (`--json` for the full rule bodies). Walk the user through them one at a time and keep the ones they confirm; `snout init --write` writes them all for editing.

## Explaining a finding

- `snout explain <SN-id>` prints the finding with a Mermaid diagram of the smallest subgraph that shows it. Paste it into PR descriptions or use it to explain a finding to the user. `snout explain <file>` lists every finding in a file.
