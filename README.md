<p align="center">
  <img src="docs/logo.svg" width="128" alt="snout logo: a dog's nose">
</p>

<h1 align="center">snout</h1>

<p align="center"><strong>Sniffs out the architecture smells that live between files.</strong></p>

ESLint looks at one file at a time. Architecture rot happens between files: an import that crosses a boundary, a loop between modules, a helper copied instead of imported, a folder that turns into a junk drawer. snout builds the import graph of a TypeScript or JavaScript repo and checks those.

> **Experimental.** The rule format and CLI may still change.

![snout sniff on examples/messy](docs/demo.gif)

## Try it

Paste this into your coding agent:

```text
Find architecture problems in this repo with snout
(https://github.com/peelar/snout). Install it with
`curl -fsSL https://github.com/peelar/snout/releases/latest/download/snout-installer.sh | sh`.
Run `snout init` to see the rules it proposes from the code as it is, then
`snout init --write` and `snout sniff`. Explain each finding in plain words,
most important first, with a suggested fix. Don't change any code yet.
```

Or install it yourself (macOS, Linux; Windows has a PowerShell installer on the [releases page](https://github.com/peelar/snout/releases)):

```sh
curl -fsSL https://github.com/peelar/snout/releases/latest/download/snout-installer.sh | sh
```

[`examples/messy`](examples/messy) is a small podcast app with nine planted problems. Run `snout sniff` inside it.

## Why

Coding agents solve the task in front of them and ignore the shape of the codebase. They import from whichever module has what they need, even when that closes a loop, and write a helper that already exists three folders away. Each change passes review. A few months later the modules can't be pulled apart.

snout catches that as it happens. Problems that already exist go into a baseline, so only new ones fail. Each finding says what it found, why the rule exists and how to fix it, which is enough for an agent to fix it alone. It's written in Rust on [Oxc](https://oxc.rs), so it's fast enough to run after every edit: about 0.2 s for the 1,700 source files of [saleor/apps](https://github.com/saleor/apps).

## What it catches

| Rule | Example |
|---|---|
| `imports` | Apps never import other apps. Packages never import apps. |
| `entrypoint` | Use `@acme/errors`, not `@acme/errors/src/base-error`. |
| `layers` | `ui` → `features` → `domain`, never back. |
| `cycles` | No import loops, between files or between modules. |
| `placement` | Anything extending `BaseWorker` lives in `workers/`. |
| `folders` | No `utils/` or `helpers/`. No folder with more than 30 files. |
| `limits` | One exported component per file in the UI kit. |
| `glossary` | We say "worker", not "job" or "task". |
| `infer/new-element-edge` | Two modules that never depended on each other now do. An error if it closes a loop. |
| `infer/duplicate-code` | A near copy of a function elsewhere in the package, renamed variables included. |
| `infer/undeclared-dependency` | An import of a package the nearest `package.json` doesn't list. |

You write the first eight in `snout.jsonc`, and `snout init` proposes them from your code. The `infer/` ones need no config. Errors fail the run. Warnings don't, but they should be fixed or explained.

`snout fix` hands each finding to Claude Code or Codex and checks that it is gone afterwards.

More in [docs/usage.md](docs/usage.md) (setup, agents, fixing, CI) and [docs/configuration.md](docs/configuration.md).

## Compared to other tools

| | snout | ESLint + [boundaries](https://github.com/javierbrea/eslint-plugin-boundaries) / [import-x](https://github.com/un-ts/eslint-plugin-import-x) | [dependency-cruiser](https://github.com/sverweij/dependency-cruiser) | [archlinter/archlint](https://github.com/archlinter/archlint) |
|---|---|---|---|---|
| Import rules you declare | ✓ | ✓ | ✓ | layers only |
| Cycles between files | ✓ | ✓ | ✓ | ✓ |
| Loops between modules | ✓ | — | — | between packages |
| New coupling between modules, against the base branch | ✓ | — | — | — |
| Only new problems fail | ✓ | ✓ | ✓ | ✓ |
| Copied code | ✓ | — | — | ✓ |
| Undeclared dependencies | ✓ | ✓ | ✓ | — |
| Folder names and sizes | ✓ | names, with [check-file](https://github.com/dukeluo/eslint-plugin-check-file) | — | — |
| Metrics: complexity, god modules, coupling | — | complexity | some | ✓ |
| Proposes rules from your code | ✓ | — | — | — |
| Agent integration | `AGENTS.md`, skill, hooks for Claude Code and Codex | — | — | MCP server |
| Maturity | experimental | mature | mature | young |

On [`examples/messy`](examples/messy), the ESLint setup in [`eslint.config.mjs`](examples/messy/eslint.config.mjs) finds 4 of the 9 problems (5 once `slugify` is installed). If you only need declared import rules and already run ESLint or dependency-cruiser, stay with them.

## What we learned so far

- On a large private monorepo, replaying its last 100 merged commits flagged 13. We'd act on about 10. Three would have failed CI, all on real new loops.
- Agents with snout's hooks addressed every finding in their replies, but in a small A/B test their final code was the same as without it.
- Duplicate detection skips groups of three or more look-alikes, since one handler per webhook is a template rather than a copy. A copy that joins an existing pair is still reported, because the baseline (or the base branch with `--diff`) shows the pair came first.

## Status

TypeScript and JavaScript, the `<script>` blocks of Vue and Svelte files, single packages and monorepos, tsconfig path aliases. Not yet: editor integration. MIT licensed.
