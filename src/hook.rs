//! Hook entry points for coding agents: findings go back to the agent while it works.
//!
//! The agent pipes a JSON payload to `snout hook <name>`. A hook that has something to say
//! prints it on stderr and exits 2, which hands the text to the agent.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Result, bail};

use crate::config::{self, Severity};
use crate::finding::Finding;
use crate::project::Project;
use crate::{analyze, analyze_with, baseline, report, revision, scan};

pub fn run(name: &str, cwd: &Path, t0: Instant) -> Result<()> {
    // Claude Code and Codex send the same payload and read the same reply.
    let agent = name.strip_suffix("-stop").unwrap_or(name);
    if !crate::install::HOOK_AGENTS.contains(&agent) {
        bail!(
            "unknown hook `{name}` (supported: {})",
            crate::install::HOOK_AGENTS
                .map(|a| format!("{a}, {a}-stop"))
                .join(", ")
        );
    }
    let mut input = String::new();
    std::io::Read::read_to_string(&mut std::io::stdin(), &mut input)?;
    let payload: serde_json::Value = serde_json::from_str(&input).unwrap_or_default();
    // The agent's working directory, when the payload names one.
    let dir = payload
        .pointer("/cwd")
        .and_then(|c| c.as_str())
        .map(PathBuf::from)
        .unwrap_or(cwd.to_path_buf());
    if name.ends_with("-stop") {
        return stop(&payload, &dir, t0);
    }
    match payload
        .pointer("/tool_input/file_path")
        .and_then(|f| f.as_str())
    {
        Some(file) => after_edit(file, &dir, cwd, t0),
        // A shell command may have edited files too.
        None => after_shell(&dir, t0),
    }
}

/// Hand `findings` to the agent under `header`, and end the process.
fn interrupt(header: &str, findings: &[Finding], limit: usize, p: &Project, t0: Instant) -> ! {
    let sum = report::Summary {
        files: p.graph.files.len(),
        baselined: 0,
        suppressed: 0,
        filtered_out: 0,
        ms: t0.elapsed().as_millis(),
        repo_prefix: String::new(),
    };
    eprint!(
        "{header}\n\n{}",
        report::render(findings, report::Format::Agent, &sum, Some(limit))
    );
    std::process::exit(2);
}

/// After an edit: errors in the edited file interrupt; warnings wait for the end of the turn.
fn after_edit(file: &str, dir: &Path, cwd: &Path, t0: Instant) -> Result<()> {
    let file = if Path::new(file).is_absolute() {
        PathBuf::from(file)
    } else {
        dir.join(file)
    };
    let start = file.parent().map_or(cwd.to_path_buf(), Path::to_path_buf);
    let Some(cfg) = config::find_config(&start) else {
        return Ok(());
    };
    let p = Project::load(cwd, Some(&cfg))?;
    let canon = std::fs::canonicalize(&file).unwrap_or(file);
    let Ok(rel) = canon.strip_prefix(std::fs::canonicalize(&p.root)?) else {
        return Ok(());
    };
    let rel = scan::to_slash(rel);
    let only: BTreeSet<String> = [rel.clone()].into();
    let mine: Vec<Finding> = analyze(&p, true, None)?
        .findings
        .into_iter()
        .filter(|f| baseline::touches(f, &only))
        .collect();
    if !mine.iter().any(|f| f.severity == Severity::Error) {
        return Ok(());
    }
    interrupt(
        &format!("snout found architecture issues in {rel}:"),
        &mine,
        10,
        &p,
        t0,
    )
}

/// After a shell command: errors in files changed since HEAD. Agents edit files through the
/// shell too (sed, scripts), and the edit hook never sees those.
fn after_shell(dir: &Path, t0: Instant) -> Result<()> {
    let Some(cfg) = config::find_config(dir) else {
        return Ok(());
    };
    let p = Project::load(dir, Some(&cfg))?;
    let changed = match baseline::changed_files(&p.root, "HEAD") {
        Ok(c) if !c.is_empty() => c,
        _ => return Ok(()),
    };
    let mine: Vec<Finding> = analyze(&p, true, None)?
        .findings
        .into_iter()
        .filter(|f| f.severity == Severity::Error && baseline::touches(f, &changed))
        .collect();
    if mine.is_empty() {
        return Ok(());
    }
    interrupt(
        "snout found architecture issues in your uncommitted changes:",
        &mine,
        10,
        &p,
        t0,
    )
}

/// End of a turn: every new finding (errors and warnings) in files the turn changed, so
/// warnings get an answer too. The agent continues the turn when this exits 2.
fn stop(payload: &serde_json::Value, dir: &Path, t0: Instant) -> Result<()> {
    // Already continuing because of this hook: let the agent finish.
    if payload
        .pointer("/stop_hook_active")
        .and_then(|b| b.as_bool())
        == Some(true)
    {
        return Ok(());
    }
    let Some(cfg) = config::find_config(dir) else {
        return Ok(());
    };
    let p = Project::load(dir, Some(&cfg))?;
    let changed = match baseline::changed_files(&p.root, "HEAD") {
        Ok(c) if !c.is_empty() => c,
        _ => return Ok(()),
    };
    let edge_base = revision::load_base(&p, "HEAD")
        .ok()
        .map(|bp| baseline::of_revision(&bp.graph));
    let mine: Vec<Finding> = analyze_with(&p, true, None, edge_base)?
        .findings
        .into_iter()
        .filter(|f| baseline::touches(f, &changed))
        .collect();
    if mine.is_empty() {
        return Ok(());
    }
    interrupt(
        "snout: before you finish, fix these or say why each is fine (errors must be fixed or carry an `snout-ignore <rule>: <reason>`):",
        &mine,
        15,
        &p,
        t0,
    )
}
