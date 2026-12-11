//! `snout fix`: hand each finding to a coding agent, then check what the agent did.
//!
//! A finding counts as fixed only when a fresh run no longer reports it, nothing new appeared,
//! and the code changed rather than the rules: an added `snout-ignore` is reported as
//! suppressed, and an edited config or baseline is put back.

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::config::Severity;
use crate::finding::Finding;
use crate::{Scope, Scoped, baseline, explain, report, scoped};

/// Agent CLIs snout knows how to run without a terminal.
pub const AGENTS: [&str; 2] = ["claude", "codex"];

/// How long one finding may take before the agent is stopped.
const AGENT_TIMEOUT: Duration = Duration::from_secs(20 * 60);

pub struct Options {
    /// `claude` or `codex`; `None` picks the first one installed.
    pub agent: Option<String>,
    /// Any other agent: a shell command that reads the prompt on stdin and prints its reply.
    pub agent_command: Option<String>,
    /// Stop after this many findings.
    pub limit: usize,
    /// Print each prompt instead of running the agent.
    pub dry_run: bool,
}

enum Runner {
    Claude,
    Codex,
    Custom(String),
}

impl Runner {
    fn pick(opts: &Options) -> Result<Runner> {
        if let Some(cmd) = &opts.agent_command {
            return Ok(Runner::Custom(cmd.clone()));
        }
        let name = match &opts.agent {
            Some(name) => name.clone(),
            None => AGENTS
                .iter()
                .find(|a| on_path(a))
                .map(|a| a.to_string())
                .with_context(|| {
                    format!(
                        "found none of {} on PATH; install one, or pass --agent-command",
                        AGENTS.join(", ")
                    )
                })?,
        };
        match name.as_str() {
            "claude" => Ok(Runner::Claude),
            "codex" => Ok(Runner::Codex),
            other => bail!(
                "unknown agent `{other}` (supported: {}); for any other, pass --agent-command",
                AGENTS.join(", ")
            ),
        }
    }

    fn name(&self) -> &str {
        match self {
            Runner::Claude => "claude",
            Runner::Codex => "codex",
            Runner::Custom(cmd) => cmd,
        }
    }

    /// Run the agent in `root` on `prompt` and return its final message.
    fn run(&self, root: &Path, prompt: &str) -> Result<String> {
        let reply_file = std::env::temp_dir().join(format!("snout-fix-{}.txt", std::process::id()));
        let mut cmd = match self {
            Runner::Claude => {
                let mut c = Command::new("claude");
                // Edits are accepted; the shell is limited to checking the fix and moving files.
                c.args([
                    "--print",
                    "--permission-mode",
                    "acceptEdits",
                    "--allowedTools",
                ])
                .args([
                    "Bash(snout:*)",
                    "Bash(git mv:*)",
                    "Bash(git rm:*)",
                    "Bash(mkdir:*)",
                ]);
                c
            }
            Runner::Codex => {
                let mut c = Command::new("codex");
                c.args([
                    "exec",
                    "--sandbox",
                    "workspace-write",
                    "--output-last-message",
                ])
                .arg(&reply_file)
                .arg("-");
                c
            }
            Runner::Custom(line) => {
                let mut c = Command::new(if cfg!(windows) { "cmd" } else { "sh" });
                c.arg(if cfg!(windows) { "/C" } else { "-c" }).arg(line);
                c
            }
        };
        let mut child = cmd
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("starting `{}`", self.name()))?;
        child
            .stdin
            .take()
            .expect("stdin is piped")
            .write_all(prompt.as_bytes())?;
        // Read both pipes while waiting, so a talkative agent never blocks on a full one.
        fn drain(pipe: impl std::io::Read + Send + 'static) -> std::thread::JoinHandle<String> {
            std::thread::spawn(move || {
                let mut pipe = pipe;
                let mut text = String::new();
                let _ = pipe.read_to_string(&mut text);
                text
            })
        }
        let out = drain(child.stdout.take().expect("stdout is piped"));
        let err = drain(child.stderr.take().expect("stderr is piped"));
        let started = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if started.elapsed() > AGENT_TIMEOUT {
                let _ = child.kill();
                bail!(
                    "`{}` was still running after {} minutes",
                    self.name(),
                    AGENT_TIMEOUT.as_secs() / 60
                );
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        let (out, err) = (
            out.join().unwrap_or_default(),
            err.join().unwrap_or_default(),
        );
        if !status.success() {
            let tail: Vec<&str> = err.lines().rev().take(5).collect();
            bail!(
                "`{}` exited with {status}: {}",
                self.name(),
                tail.into_iter().rev().collect::<Vec<_>>().join(" / ")
            );
        }
        let reply = match self {
            Runner::Codex => {
                let text = std::fs::read_to_string(&reply_file).unwrap_or_default();
                let _ = std::fs::remove_file(&reply_file);
                text
            }
            _ => out,
        };
        Ok(reply.trim().to_string())
    }
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths)
            .any(|dir| dir.join(program).is_file() || dir.join(format!("{program}.exe")).is_file())
    })
}

/// The `snout sniff` command that shows the same findings `fix` is working on.
fn check_command(scope: &Scope) -> String {
    let mut cmd = String::from("snout sniff --format agent");
    if let Some(base) = &scope.diff {
        cmd.push_str(" --diff");
        if !base.is_empty() {
            cmd.push_str(&format!(" {base}"));
        }
    }
    if let Some(rule) = &scope.rule {
        cmd.push_str(&format!(" --rule {rule}"));
    }
    if scope.no_baseline {
        cmd.push_str(" --no-baseline");
    }
    for path in &scope.paths {
        cmd.push_str(&format!(" {}", path.display()));
    }
    cmd
}

fn prompt(f: &Finding, others: &[&Finding], scope: &Scope) -> String {
    let mut s = String::from(
        "snout, this repository's architecture linter, reported the finding below. Fix its cause in the code.\n\n",
    );
    s.push_str(explain::render(f, explain::DiagramFormat::Md).trim_end());
    s.push_str(&format!(
        "\n\nThe job:\n\
         - Change code only. `snout.jsonc`, `.snout/` and `snout-ignore` comments stay as they are.\n\
         - Keep behavior the same and touch only what the fix needs.\n\
         - If the finding describes something intended, change nothing and reply with the reason.\n\n\
         Check with `{}`. Done when {} is gone and every finding it lists is one of these: {}.\n\n\
         Reply with one sentence: what you changed, or why you changed nothing.\n",
        check_command(scope),
        f.id,
        if others.is_empty() {
            "(none)".to_string()
        } else {
            others.iter().map(|o| o.id.as_str()).collect::<Vec<_>>().join(", ")
        }
    ));
    s
}

/// The files that hold the rules: an agent that edits them has changed the question, not the code.
struct Rules(Vec<(PathBuf, Option<Vec<u8>>)>);

impl Rules {
    fn read(found: &Scoped) -> Rules {
        let mut files = vec![found.p.root.join(baseline::BASELINE_FILE)];
        files.extend(found.p.config_path.clone());
        Rules(
            files
                .into_iter()
                .map(|f| {
                    let bytes = std::fs::read(&f).ok();
                    (f, bytes)
                })
                .collect(),
        )
    }

    /// Put back any rule file that changed; true if one had.
    fn restore(&self) -> Result<bool> {
        let mut changed = false;
        for (path, before) in &self.0 {
            if std::fs::read(path).ok() == *before {
                continue;
            }
            changed = true;
            match before {
                Some(bytes) => std::fs::write(path, bytes)?,
                None => std::fs::remove_file(path)?,
            }
        }
        Ok(changed)
    }
}

enum Outcome {
    Fixed,
    /// Gone, but the run now reports this many findings that were not there before.
    FixedWithNew(usize),
    /// Gone because of a new `snout-ignore`.
    Suppressed,
    /// The agent edited the config or the baseline; the edit was undone.
    RulesChanged,
    Remains,
    AgentFailed(String),
}

/// The agent's reply, cut to its first sentence so each finding stays a few lines.
fn gist(text: &str) -> String {
    const MAX: usize = 160;
    let line = text
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim();
    let sentence = match line.find(". ") {
        Some(end) => &line[..=end],
        None => line,
    };
    if sentence.chars().count() <= MAX {
        return sentence.to_string();
    }
    let cut: String = sentence.chars().take(MAX).collect();
    format!("{}…", cut.trim_end())
}

/// Returns the process exit code: 1 when errors remain, like `sniff`.
pub fn run(cwd: &Path, config: Option<&Path>, scope: &Scope, opts: &Options) -> Result<i32> {
    let color = std::io::IsTerminal::is_terminal(&std::io::stdout());
    let (red, yel, grn, dim, bold, rst) = if color {
        (
            "\x1b[31m", "\x1b[33m", "\x1b[32m", "\x1b[2m", "\x1b[1m", "\x1b[0m",
        )
    } else {
        ("", "", "", "", "", "")
    };
    let mut found = scoped(cwd, config, scope)?;
    if found.a.findings.is_empty() {
        println!("{bold}✓ no architecture findings{rst}");
        return Ok(0);
    }
    let runner = if opts.dry_run {
        None
    } else {
        Some(Runner::pick(opts)?)
    };
    let total = found.a.findings.len();
    let planned = total.min(opts.limit);
    match &runner {
        Some(r) => println!(
            "Fixing {} with {}{}\n",
            report::plural(planned, "finding"),
            r.name(),
            if planned < total {
                format!(" ({total} found; raise --limit for more)")
            } else {
                String::new()
            }
        ),
        None => println!(
            "{} to fix; the prompts follow.\n",
            report::plural(planned, "finding")
        ),
    }

    let mut attempted: HashSet<String> = HashSet::new();
    let (mut fixed, mut suppressed, mut left) = (0, 0, 0);
    while attempted.len() < opts.limit {
        // Errors first, in reading order; each finding gets one attempt.
        let mut queue: Vec<&Finding> = found.a.findings.iter().collect();
        queue.sort_by_key(|f| (f.severity != Severity::Error, f.file.clone(), f.line));
        let Some(f) = queue
            .iter()
            .find(|f| !attempted.contains(&f.fingerprint))
            .copied()
        else {
            break;
        };
        attempted.insert(f.fingerprint.clone());
        let (mark, c) = match f.severity {
            Severity::Error => ("✖", red),
            _ => ("⚠", yel),
        };
        let place = if f.line == 0 {
            f.file.clone()
        } else {
            format!("{}:{}", f.file, f.line)
        };
        println!(
            "{c}{mark} {bold}{}{rst}  {place}  {dim}{}{rst}\n  {}",
            f.rule, f.id, f.message
        );
        let others: Vec<&Finding> = queue
            .iter()
            .filter(|o| o.fingerprint != f.fingerprint)
            .copied()
            .collect();
        let text = prompt(f, &others, scope);
        let Some(runner) = &runner else {
            println!("\n{text}");
            continue;
        };
        std::io::stdout().flush()?;

        // A finding that moved with its file is the same finding: its rule and message still match.
        let same = |a: &Finding, rule: &str, message: &str| a.rule == rule && a.message == message;
        let before: Vec<(String, String)> = found
            .a
            .findings
            .iter()
            .map(|f| (f.rule.clone(), f.message.clone()))
            .collect();
        let (target, rule, message) = (f.fingerprint.clone(), f.rule.clone(), f.message.clone());
        let alike_before = before
            .iter()
            .filter(|b| **b == (rule.clone(), message.clone()))
            .count();
        let suppressed_before = found.a.suppressed;
        let rules = Rules::read(&found);
        let reply = runner.run(&found.p.root, &text);
        let rules_changed = rules.restore()?;
        found = scoped(cwd, config, scope)?;
        let after = &found.a.findings;
        let gone = !after.iter().any(|f| f.fingerprint == target)
            && after.iter().filter(|f| same(f, &rule, &message)).count() < alike_before;
        let new = after
            .iter()
            .filter(|f| !before.iter().any(|(r, m)| same(f, r, m)))
            .count();
        let outcome = match &reply {
            Err(e) => Outcome::AgentFailed(format!("{e:#}")),
            Ok(_) if rules_changed => Outcome::RulesChanged,
            Ok(_) if !gone => Outcome::Remains,
            Ok(_) if found.a.suppressed > suppressed_before => Outcome::Suppressed,
            Ok(_) if new > 0 => Outcome::FixedWithNew(new),
            Ok(_) => Outcome::Fixed,
        };
        let said = reply.as_deref().map(gist).unwrap_or_default();
        let (line, counter) = match &outcome {
            Outcome::Fixed => (format!("{grn}✓ fixed{rst}"), &mut fixed),
            Outcome::FixedWithNew(n) => (
                format!(
                    "{yel}✓ fixed, with {}{rst}",
                    report::plural(*n, "new finding")
                ),
                &mut fixed,
            ),
            Outcome::Suppressed => (
                format!("{yel}– suppressed with a snout-ignore, not fixed{rst}"),
                &mut suppressed,
            ),
            Outcome::RulesChanged => (
                format!(
                    "{red}✖ the agent edited the rules instead of the code; snout put them back{rst}"
                ),
                &mut left,
            ),
            Outcome::Remains => (format!("{yel}– still there{rst}"), &mut left),
            Outcome::AgentFailed(e) => (format!("{red}✖ {e}{rst}"), &mut left),
        };
        *counter += 1;
        if said.is_empty() {
            println!("  {line}\n");
        } else {
            println!("  {line} {dim}·{rst} {said}\n");
        }
    }
    if runner.is_none() {
        return Ok(0);
    }
    let errors = found
        .a
        .findings
        .iter()
        .filter(|f| f.severity == Severity::Error)
        .count();
    let warnings = found.a.findings.len() - errors;
    println!(
        "{bold}{fixed} fixed, {suppressed} suppressed, {left} left{rst} · now {}, {}",
        report::plural(errors, "error"),
        report::plural(warnings, "warning")
    );
    Ok(if errors > 0 { 1 } else { 0 })
}
