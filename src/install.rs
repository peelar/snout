//! `snout init --agent`: put the agent skill into the repo and wire Claude Code hooks.

use std::path::Path;

use anyhow::{Context, Result};

pub const SKILL: &str = include_str!("../skills/snout/SKILL.md");

pub fn install(root: &Path) -> Result<Vec<String>> {
    let mut done = Vec::new();
    for dir in [".claude/skills/snout", ".agents/skills/snout"] {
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
    {
        let p = root.join(".claude/settings.json");
        let mut v: serde_json::Value = if p.is_file() {
            serde_json::from_str(&std::fs::read_to_string(&p)?)
                .context("parsing .claude/settings.json")?
        } else {
            serde_json::json!({})
        };
        let entry = serde_json::json!({
            "matcher": "Edit|Write|MultiEdit|Bash",
            "hooks": [{ "type": "command", "command": "snout hook claude" }]
        });
        let list = v
            .as_object_mut()
            .unwrap()
            .entry("hooks")
            .or_insert(serde_json::json!({}))
            .as_object_mut()
            .context("`hooks` is not an object")?
            .entry("PostToolUse")
            .or_insert(serde_json::json!([]));
        let arr = list
            .as_array_mut()
            .context("`hooks.PostToolUse` is not an array")?;
        // Replace an older snout entry, so a narrower matcher gets updated.
        arr.retain(|e| !e.to_string().contains("snout hook claude\""));
        arr.push(entry);
        // End of turn: warnings too, once per turn.
        let stop = v
            .as_object_mut()
            .unwrap()
            .get_mut("hooks")
            .and_then(|h| h.as_object_mut())
            .context("`hooks` is not an object")?
            .entry("Stop")
            .or_insert(serde_json::json!([]));
        let arr = stop
            .as_array_mut()
            .context("`hooks.Stop` is not an array")?;
        if !arr
            .iter()
            .any(|e| e.to_string().contains("snout hook claude-stop"))
        {
            arr.push(serde_json::json!({ "hooks": [{ "type": "command", "command": "snout hook claude-stop" }] }));
        }
        std::fs::write(&p, serde_json::to_string_pretty(&v)? + "\n")?;
        done.push("added PostToolUse (errors after each edit or shell command) and Stop (all findings at the end of a turn) hooks to .claude/settings.json".into());
    }
    Ok(done)
}
