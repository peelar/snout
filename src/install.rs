//! `snout init --agent`: tell coding agents about snout, and wire the hooks of those that have them.

use std::path::Path;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

pub const SKILL: &str = include_str!("../skills/snout/SKILL.md");

/// Agents whose hooks snout can install. Every other agent learns about snout from AGENTS.md.
pub const HOOK_AGENTS: [&str; 2] = ["claude", "codex"];

const AGENTS_FILE: &str = "AGENTS.md";
const BLOCK_START: &str = "<!-- snout:start -->";
const BLOCK_END: &str = "<!-- snout:end -->";

/// What every agent reads on every turn: when to run snout and what a finding demands.
/// The skill carries the rest.
const AGENTS_BLOCK: &str = "## Architecture checks

`snout` checks how files relate: imports, placement, folder layout, naming.

- After adding an import, file or folder, run `snout sniff --diff --format agent`.
- Error: fix it, or keep the code and write `// snout-ignore <rule-id>: <reason>` next to it.
- Warning: fix it, or say in your reply why this case is fine.
- Accepting findings (`--update-baseline`) is the user's call.

Recording a convention as a rule, or drawing a finding: `.agents/skills/snout/SKILL.md`.";

/// `agents`: whose hooks to install; empty means all of `HOOK_AGENTS`.
pub fn install(root: &Path, agents: &[String]) -> Result<Vec<String>> {
    for a in agents {
        if !HOOK_AGENTS.contains(&a.as_str()) {
            bail!(
                "no hooks for `{a}` (supported: {}); it still reads {AGENTS_FILE}",
                HOOK_AGENTS.join(", ")
            );
        }
    }
    let wants = |agent: &str| agents.is_empty() || agents.iter().any(|a| a == agent);
    let mut done = Vec::new();

    let mut skill_dirs = vec![".agents/skills/snout"];
    if wants("claude") {
        skill_dirs.push(".claude/skills/snout");
    }
    for dir in skill_dirs {
        let p = root.join(dir).join("SKILL.md");
        std::fs::create_dir_all(p.parent().unwrap())?;
        std::fs::write(&p, SKILL)?;
        done.push(format!("wrote {dir}/SKILL.md"));
    }
    std::fs::create_dir_all(root.join(".snout"))?;
    std::fs::write(
        root.join(".snout/schema.json"),
        crate::config::json_schema(),
    )?;
    done.push("wrote .snout/schema.json".into());

    write_agents_block(root)?;
    done.push(format!(
        "added the snout section to {AGENTS_FILE} (read by Codex, Cursor, Copilot and others)"
    ));

    // Both agents take the same hook shape: errors after each edit or shell command, then
    // every finding once at the end of a turn.
    for (agent, file, matcher) in [
        (
            "claude",
            ".claude/settings.json",
            "Edit|Write|MultiEdit|Bash",
        ),
        ("codex", ".codex/hooks.json", "apply_patch|Bash"),
    ] {
        if !wants(agent) {
            continue;
        }
        write_hooks(root, file, agent, matcher)?;
        done.push(format!(
            "added PostToolUse (errors after each edit or shell command) and Stop (all findings at the end of a turn) hooks to {file}"
        ));
    }
    if wants("codex") {
        done.push(
            "Codex runs project hooks only after you review them: open Codex here and run /hooks"
                .into(),
        );
    }
    Ok(done)
}

/// Put the snout section into AGENTS.md, replacing an earlier one in place.
fn write_agents_block(root: &Path) -> Result<()> {
    let path = root.join(AGENTS_FILE);
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let block = format!("{BLOCK_START}\n{AGENTS_BLOCK}\n{BLOCK_END}\n");
    let new = match (old.find(BLOCK_START), old.find(BLOCK_END)) {
        (Some(start), Some(end)) if start < end => {
            let rest = old[end + BLOCK_END.len()..].trim_start_matches('\n');
            let gap = if rest.is_empty() { "" } else { "\n" };
            format!("{}{block}{gap}{rest}", &old[..start])
        }
        _ if old.trim().is_empty() => block,
        _ => format!("{}\n\n{block}", old.trim_end()),
    };
    std::fs::write(&path, new)?;
    Ok(())
}

/// Merge snout's two hooks into an agent's hook file, keeping everything else in it.
fn write_hooks(root: &Path, file: &str, agent: &str, matcher: &str) -> Result<()> {
    let p = root.join(file);
    let mut v: Value = if p.is_file() {
        serde_json::from_str(&std::fs::read_to_string(&p)?)
            .with_context(|| format!("parsing {file}"))?
    } else {
        json!({})
    };
    let hooks = v
        .as_object_mut()
        .with_context(|| format!("{file} is not an object"))?
        .entry("hooks")
        .or_insert(json!({}))
        .as_object_mut()
        .context("`hooks` is not an object")?;
    for (event, command, matcher) in [
        ("PostToolUse", format!("snout hook {agent}"), Some(matcher)),
        ("Stop", format!("snout hook {agent}-stop"), None),
    ] {
        let list = hooks
            .entry(event)
            .or_insert(json!([]))
            .as_array_mut()
            .with_context(|| format!("`hooks.{event}` is not an array"))?;
        // Replace an older snout entry, so a changed matcher gets updated.
        list.retain(|e| {
            !e.pointer("/hooks/0/command")
                .is_some_and(|c| c.as_str() == Some(&command))
        });
        let mut entry = json!({ "hooks": [{ "type": "command", "command": command }] });
        if let Some(m) = matcher {
            entry["matcher"] = json!(m);
        }
        list.push(entry);
    }
    std::fs::create_dir_all(p.parent().unwrap())?;
    std::fs::write(&p, serde_json::to_string_pretty(&v)? + "\n")?;
    Ok(())
}
