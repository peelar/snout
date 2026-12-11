# Our repo

Use pnpm.

<!-- snout:start -->
## Architecture checks

`snout` checks how files relate: imports, placement, folder layout, naming.

- After adding an import, file or folder, run `snout sniff --diff --format agent`.
- Error: fix it, or keep the code and write `// snout-ignore <rule-id>: <reason>` next to it.
- Warning: fix it, or say in your reply why this case is fine.
- Accepting findings (`--update-baseline`) is the user's call.

Recording a convention as a rule, or drawing a finding: `.agents/skills/snout/SKILL.md`.
<!-- snout:end -->
