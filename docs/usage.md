# Using snout

## Setting up a repo

```sh
snout init                      # propose rules from the code as it is, with the numbers behind each
snout init --write --agent      # write snout.jsonc; set up coding agents
snout sniff --update-baseline   # accept what's already there
snout sniff --diff              # from now on: only what this branch changed
```

`init` reads the import graph and proposes rules that already hold, like "0 imports between the 16 apps today", so you start from conventions the code already follows. Each rule carries `why` and `fix`, and can carry `tests`: an import that should pass and one that shouldn't. A rule whose tests fail stops snout with a config error. The format is in [configuration.md](configuration.md).

To silence one finding, leave a reason next to it:

```ts
// snout-ignore infer/new-element-edge: playback owns the skip interval until settings move to their own module
import { SKIP_SECONDS } from "@/modules/playback/player";
```

## Coding agents

`snout init --agent` sets up three things:

- A section in `AGENTS.md`, which Codex, Cursor, Copilot and most other agents read: when to run snout and what a finding demands.
- A skill (`.agents/skills/snout`, `.claude/skills/snout`) for recording conventions as rules and explaining findings.
- Hooks for Claude Code (`.claude/settings.json`) and Codex (`.codex/hooks.json`). After each edit or shell command, errors in the changed files go back to the agent. At the end of its turn, it gets everything else. Codex runs project hooks only after you review them with `/hooks`.

`--agent claude` or `--agent codex` installs the hooks of that agent only.

## CI

```sh
snout sniff --diff origin/main   # exit 1 on errors; add --max-warnings 0 to fail on warnings too
```

`--format github` puts each finding on the pull request diff as an annotation; [`examples/github-workflow.yml`](../examples/github-workflow.yml) uses it. `--format sarif` writes SARIF 2.1.0 for GitHub code scanning and other viewers:

```yaml
- run: snout sniff --format sarif > snout.sarif
  continue-on-error: true
- uses: github/codeql-action/upload-sarif@v3
  with:
    sarif_file: snout.sarif
```

## Commands

| Command | Does |
|---|---|
| `sniff [paths]` | Run all rules. `--diff [base]`, `--format pretty\|agent\|json\|github\|sarif`, `--rule <prefix>`, `--no-baseline`, `--max-warnings N`, `--update-baseline`. Exits 1 on errors. |
| `explain <id\|file>` | A finding with a Mermaid diagram of the smallest part of the graph that shows it. |
| `init` | Propose rules; `--write`, `--json`, `--agent [claude,codex]`. |
