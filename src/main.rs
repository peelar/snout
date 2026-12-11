mod baseline;
mod cache;
mod config;
mod elements;
mod explain;
mod finding;
mod fix;
mod graph;
mod hook;
mod infer;
mod init;
mod install;
mod naming;
mod project;
mod report;
mod revision;
mod rules;
mod scan;
mod sfc;

use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};

use crate::finding::Finding;
use crate::project::Project;

#[derive(Parser)]
#[command(
    name = "snout",
    version,
    disable_help_subcommand = true,
    about = "Architecture linter: checks how files relate, with diagnostics written for coding agents"
)]
struct Cli {
    /// Path to snout.jsonc (default: search upward from the directory).
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    /// Directory to analyze (default: current directory).
    #[arg(long, short = 'C', global = true)]
    dir: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run all rules and print findings. Exits 1 when there are errors.
    Sniff {
        /// Only report findings in these files or folders.
        paths: Vec<PathBuf>,
        /// Only report findings in files changed against BASE (default: the main branch).
        #[arg(long, num_args = 0..=1, default_missing_value = "")]
        diff: Option<String>,
        #[arg(long, value_enum, default_value = "pretty")]
        format: report::Format,
        /// Ignore the baseline and report everything.
        #[arg(long)]
        no_baseline: bool,
        /// Accept every current finding: write .snout/baseline.json. Later runs report only new ones.
        #[arg(long, conflicts_with_all = ["paths", "diff", "no_baseline", "rule"])]
        update_baseline: bool,
        /// Show at most N findings.
        #[arg(long)]
        limit: Option<usize>,
        /// Only run rules whose id starts with this prefix.
        #[arg(long)]
        rule: Option<String>,
        /// Also fail when there are more than N warnings.
        #[arg(long)]
        max_warnings: Option<usize>,
    },
    /// Hand each finding to a coding agent, then check that it is gone. Exits 1 when errors remain.
    Fix {
        /// Only fix findings in these files or folders.
        paths: Vec<PathBuf>,
        /// Only fix findings in files changed against BASE (default: the main branch).
        #[arg(long, num_args = 0..=1, default_missing_value = "")]
        diff: Option<String>,
        /// Only fix findings of rules whose id starts with this prefix.
        #[arg(long)]
        rule: Option<String>,
        /// Ignore the baseline and fix everything.
        #[arg(long)]
        no_baseline: bool,
        /// `claude` or `codex` (default: the first one installed).
        #[arg(long, conflicts_with = "agent_command")]
        agent: Option<String>,
        /// Any other agent: a shell command that reads the prompt on stdin, edits the files
        /// and prints its reply.
        #[arg(long, value_name = "COMMAND")]
        agent_command: Option<String>,
        /// Fix at most N findings; each one is a separate agent run.
        #[arg(long, default_value_t = 10)]
        limit: usize,
        /// Print the prompt for each finding instead of running the agent.
        #[arg(long)]
        dry_run: bool,
    },
    /// Show the smallest piece of graph that proves a finding.
    Explain {
        /// Finding id (`SN-1a2b3c`) or a file path (explains every finding in that file).
        target: String,
        #[arg(long, value_enum, default_value = "md")]
        format: explain::DiagramFormat,
    },
    /// Propose elements and rules from the current code, with the numbers behind each.
    Init {
        /// Write snout.jsonc (refuses to overwrite unless --force).
        #[arg(long)]
        write: bool,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        json: bool,
        /// Set up coding agents: a section in AGENTS.md, the snout skill, and hooks for Claude
        /// Code and Codex. Name agents to install only their hooks (`--agent claude,codex`).
        /// Alone, it does only that.
        #[arg(long, num_args = 0.., value_delimiter = ',', value_name = "AGENTS")]
        agent: Option<Vec<String>>,
    },
    /// Hook entry points for coding agents (reads the hook payload on stdin).
    #[command(hide = true)]
    Hook {
        /// `<agent>` (after an edit or shell command) or `<agent>-stop` (end of a turn);
        /// agents: claude, codex.
        agent: String,
    },
}

pub struct Analysis {
    pub findings: Vec<Finding>,
    pub suppressed: usize,
    pub baselined: usize,
}

/// Run every rule, then apply inline suppressions and the baseline.
/// `rule_prefix` limits both the findings and the counts to matching rules.
pub fn analyze(p: &Project, use_baseline: bool, rule_prefix: Option<&str>) -> Result<Analysis> {
    analyze_with(p, use_baseline, rule_prefix, None)
}

pub fn analyze_with(
    p: &Project,
    use_baseline: bool,
    rule_prefix: Option<&str>,
    edge_base: Option<baseline::Baseline>,
) -> Result<Analysis> {
    let base = baseline::load(&p.root)?;
    let mut findings = rules::run(&p.config, &p.graph)?;
    findings.extend(infer::run(
        &p.config,
        &p.graph,
        edge_base.as_ref().or(base.as_ref()),
    ));

    // A new element dependency that a declared import rule already flags adds nothing.
    let declared: std::collections::HashSet<(String, String)> = findings
        .iter()
        .filter(|f| f.kind == "imports")
        .filter_map(|f| f.related.first().map(|r| (f.file.clone(), r.clone())))
        .collect();
    findings.retain(|f| {
        f.rule != "infer/new-element-edge"
            || !f
                .related
                .last()
                .is_some_and(|r| declared.contains(&(f.file.clone(), r.clone())))
    });

    // Same rule, file and target on several lines: keep each, with a distinct fingerprint.
    findings.sort_by(|a, b| {
        (&a.file, a.line, &a.rule, &a.fingerprint).cmp(&(&b.file, b.line, &b.rule, &b.fingerprint))
    });
    findings
        .dedup_by(|a, b| a.fingerprint == b.fingerprint && a.line == b.line && a.file == b.file);
    let mut seen: std::collections::HashMap<String, usize> = Default::default();
    for f in &mut findings {
        let n = seen.entry(f.fingerprint.clone()).or_default();
        if *n > 0 {
            f.fingerprint = format!("{}#{}", f.fingerprint, n);
            f.id = format!("SN-{}", &finding::fingerprint(&[&f.fingerprint])[..6]);
        }
        *n += 1;
    }

    // Inline suppressions; collect the ones that never matched.
    let known_rules: std::collections::HashSet<String> =
        p.config.rules.iter().map(|r| r.id.clone()).collect();
    let mut used: std::collections::HashSet<(usize, usize)> = Default::default();
    let mut suppressed = 0;
    findings.retain(|f| {
        let Some(&i) = p.graph.index.get(&f.file) else {
            return true;
        };
        let hit = p.graph.files[i].suppressions.iter().position(|s| {
            let rule_ok = s.rule == f.rule
                || s.rule == "*"
                || (s.rule.ends_with('*') && f.rule.starts_with(s.rule.trim_end_matches('*')));
            rule_ok && (s.line == 0 || s.line == f.line)
        });
        if let Some(k) = hit {
            used.insert((i, k));
            if rule_prefix.is_none_or(|pr| f.rule.starts_with(pr)) {
                suppressed += 1;
            }
        }
        hit.is_none()
    });
    for (i, file) in p.graph.files.iter().enumerate() {
        for (k, s) in file.suppressions.iter().enumerate() {
            let line = if s.line == 0 {
                1
            } else {
                s.line.saturating_sub(1).max(1)
            };
            let is_known = known_rules.contains(&s.rule)
                || s.rule.starts_with("infer/")
                || s.rule.contains('*')
                || s.rule == "glossary"
                || s.rule.contains(".limits.");
            let problem = if !is_known {
                Some(format!(
                    "`snout-ignore {}` names no rule in snout.jsonc",
                    s.rule
                ))
            } else if !used.contains(&(i, k)) {
                Some(format!(
                    "`snout-ignore {}` suppresses nothing; remove it",
                    s.rule
                ))
            } else if s.reason.is_none() {
                Some(format!(
                    "`snout-ignore {}` has no reason; add `: <why this case is fine>`",
                    s.rule
                ))
            } else {
                None
            };
            if let Some(msg) = problem {
                findings.push(finding::Finding::new(
                    "snout/ignore",
                    "ignore",
                    config::Severity::Warn,
                    &file.path,
                    line,
                    1,
                    msg,
                    &[&s.rule, &k.to_string()],
                ));
            }
        }
    }
    if let Some(prefix) = rule_prefix {
        findings.retain(|f| f.rule.starts_with(prefix));
    }
    let mut baselined = 0;
    if use_baseline && let Some(b) = &base {
        let before = findings.len();
        findings.retain(|f| !b.findings.contains(&f.fingerprint));
        baselined = before - findings.len();
    }
    findings.sort_by(|a, b| (&a.file, a.line, &a.rule).cmp(&(&b.file, b.line, &b.rule)));
    Ok(Analysis {
        findings,
        suppressed,
        baselined,
    })
}

/// Which findings a command looks at: the same choices for `sniff` and `fix`.
pub struct Scope {
    /// Only findings in these files or folders.
    pub paths: Vec<PathBuf>,
    /// Only findings in files changed against this base; empty means the main branch.
    pub diff: Option<String>,
    /// Only rules whose id starts with this prefix.
    pub rule: Option<String>,
    pub no_baseline: bool,
}

pub struct Scoped {
    pub p: Project,
    pub a: Analysis,
    /// Findings left out because they are outside the paths or the diff.
    pub outside: usize,
}

/// Load the project and keep the findings inside `scope`.
pub fn scoped(
    cwd: &std::path::Path,
    config: Option<&std::path::Path>,
    scope: &Scope,
) -> Result<Scoped> {
    let base = match &scope.diff {
        Some(b) if b.is_empty() => Some(baseline::default_base(cwd)?),
        Some(b) => Some(b.clone()),
        None => None,
    };
    // Ask git for the changed files while the project loads.
    let changed_job = base.clone().map(|b| {
        let dir = cwd.to_path_buf();
        std::thread::spawn(move || {
            baseline::verify_ref(&dir, &b)?;
            baseline::changed_files(&dir, &b)
        })
    });
    let p = Project::load(cwd, config)?;
    if let Some(prefix) = &scope.rule {
        let known = p
            .config
            .rules
            .iter()
            .any(|r| r.id.starts_with(prefix.as_str()))
            || ["infer/", "glossary", "snout/"]
                .iter()
                .any(|k| k.starts_with(prefix.as_str()) || prefix.starts_with(k))
            || prefix.contains(".limits");
        if !known {
            bail!("no rule id starts with `{prefix}`");
        }
    }
    // In --diff mode, new element dependencies and new copies are judged against the
    // base revision.
    let wants_edges =
        !p.config.elements.is_empty() && p.config.infer.new_element_edge != config::Severity::Off;
    let wants_copies = p.config.infer.duplicate_code != config::Severity::Off;
    let edge_base = match &base {
        Some(b) if wants_edges || wants_copies => revision::load_base(&p, b)
            .ok()
            .map(|bp| baseline::of_revision(&bp.graph)),
        _ => None,
    };
    let mut a = analyze_with(&p, !scope.no_baseline, scope.rule.as_deref(), edge_base)?;
    // -C into a subfolder of the project: report only findings under it.
    let mut outside = 0;
    if let Ok(sub) = cwd.strip_prefix(std::fs::canonicalize(&p.root)?) {
        let sub = scan::to_slash(sub);
        if !sub.is_empty() {
            let before = a.findings.len();
            a.findings
                .retain(|f| f.file == sub || f.file.starts_with(&format!("{sub}/")));
            outside += before - a.findings.len();
        }
    }
    if let Some(job) = changed_job {
        let changed = job
            .join()
            .map_err(|_| anyhow::anyhow!("git thread panicked"))??;
        // git reports paths relative to where it ran; make them relative to the project root.
        let rel = cwd
            .strip_prefix(std::fs::canonicalize(&p.root)?)
            .map(scan::to_slash)
            .unwrap_or_default();
        let changed: std::collections::BTreeSet<String> = changed
            .into_iter()
            .map(|c| {
                if rel.is_empty() {
                    c
                } else {
                    format!("{rel}/{c}")
                }
            })
            .collect();
        let before = a.findings.len();
        a.findings.retain(|f| baseline::touches(f, &changed));
        outside = before - a.findings.len();
    }
    if !scope.paths.is_empty() {
        let root = std::fs::canonicalize(&p.root)?;
        let mut wanted = Vec::new();
        for path in &scope.paths {
            let abs = std::fs::canonicalize(cwd.join(path))
                .map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
            let rel = abs
                .strip_prefix(&root)
                .map_err(|_| anyhow::anyhow!("{} is outside the project", path.display()))?;
            wanted.push(scan::to_slash(rel));
        }
        let before = a.findings.len();
        a.findings.retain(|f| {
            wanted
                .iter()
                .any(|w| w.is_empty() || f.file == *w || f.file.starts_with(&format!("{w}/")))
        });
        outside += before - a.findings.len();
    }
    Ok(Scoped { p, a, outside })
}

fn main() {
    if let Err(e) = real_main() {
        eprintln!("snout: {e:#}");
        std::process::exit(2);
    }
}

fn real_main() -> Result<()> {
    let cli = Cli::parse();
    let cwd = match &cli.dir {
        Some(d) => {
            let c =
                std::fs::canonicalize(d).map_err(|e| anyhow::anyhow!("{}: {e}", d.display()))?;
            if !c.is_dir() {
                bail!("-C/--dir must be a directory: {}", d.display());
            }
            c
        }
        None => std::env::current_dir()?,
    };
    let t0 = Instant::now();
    match cli.cmd {
        Cmd::Sniff {
            paths,
            diff,
            format,
            no_baseline,
            update_baseline,
            limit,
            rule,
            max_warnings,
        } => {
            if update_baseline {
                let p = Project::load(&cwd, cli.config.as_deref())?;
                let a = analyze(&p, false, None)?;
                let b = baseline::save(&p.root, &a.findings, &p.graph)?;
                println!(
                    "Wrote {} with {} accepted findings and {} known element dependencies.",
                    baseline::BASELINE_FILE,
                    b.findings.len(),
                    b.element_edges.len()
                );
                return Ok(());
            }
            let scope = Scope {
                paths,
                diff,
                rule,
                no_baseline,
            };
            let Scoped { p, a, outside } = scoped(&cwd, cli.config.as_deref(), &scope)?;
            let sum = report::Summary {
                files: p.graph.files.len(),
                baselined: a.baselined,
                suppressed: a.suppressed,
                filtered_out: outside,
                ms: t0.elapsed().as_millis(),
                repo_prefix: match format {
                    report::Format::Github | report::Format::Sarif => {
                        baseline::repo_prefix(&p.root)
                    }
                    _ => String::new(),
                },
            };
            let limit = limit.or(if format == report::Format::Agent {
                Some(30)
            } else {
                None
            });
            println!(
                "{}",
                report::render(&a.findings, format, &sum, limit).trim_end()
            );
            let warnings = a
                .findings
                .iter()
                .filter(|f| f.severity == config::Severity::Warn)
                .count();
            if a.findings
                .iter()
                .any(|f| f.severity == config::Severity::Error)
                || max_warnings.is_some_and(|m| warnings > m)
            {
                std::process::exit(1);
            }
        }
        Cmd::Fix {
            paths,
            diff,
            rule,
            no_baseline,
            agent,
            agent_command,
            limit,
            dry_run,
        } => {
            let scope = Scope {
                paths,
                diff,
                rule,
                no_baseline,
            };
            let opts = fix::Options {
                agent,
                agent_command,
                limit,
                dry_run,
            };
            let code = fix::run(&cwd, cli.config.as_deref(), &scope, &opts)?;
            if code != 0 {
                std::process::exit(code);
            }
        }
        Cmd::Init {
            write,
            force,
            json,
            agent,
        } => {
            if let Some(agents) = &agent
                && !write
                && !json
            {
                for line in install::install(&cwd, agents)? {
                    println!("{line}");
                }
                return Ok(());
            }
            // init describes the directory it runs in, ignoring configs further up.
            let mut p = Project::from_config(cwd.clone(), None, config::Config::default())?;
            let r = init::infer(&mut p)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else {
                print!("{}", init::render_text(&r));
            }
            if write {
                let path = p.root.join(config::CONFIG_FILE);
                if path.exists() && !force {
                    bail!("{} exists; pass --force to overwrite", path.display());
                }
                let text = init::render_config(&r, &p.config);
                config::parse(&text)?;
                std::fs::write(&path, text)?;
                std::fs::create_dir_all(p.root.join(".snout"))?;
                std::fs::write(p.root.join(".snout/schema.json"), config::json_schema())?;
                eprintln!(
                    "\nWrote {}. Next: review it, then `snout sniff --update-baseline` to accept existing violations.",
                    path.display()
                );
            }
            if let Some(agents) = &agent {
                for line in install::install(&p.root, agents)? {
                    eprintln!("{line}");
                }
            }
        }
        Cmd::Hook { agent } => hook::run(&agent, &cwd, t0)?,
        Cmd::Explain { target, format } => {
            let p = Project::load(&cwd, cli.config.as_deref())?;
            let a = analyze(&p, false, None)?;
            let t = target.trim();
            let hits: Vec<&Finding> = if t.starts_with("SN-") {
                a.findings.iter().filter(|f| f.id == t).collect()
            } else {
                let rel = t.trim_start_matches("./");
                a.findings
                    .iter()
                    .filter(|f| f.file == rel || f.fingerprint.starts_with(rel))
                    .collect()
            };
            if hits.is_empty() {
                if p.graph.index.contains_key(t.trim_start_matches("./")) {
                    println!("No findings in `{t}`.");
                    return Ok(());
                }
                bail!(
                    "no finding matches `{t}` (ids look like SN-1a2b3c; run `snout sniff` to list them)"
                );
            }
            match format {
                explain::DiagramFormat::Json => {
                    println!("{}", serde_json::to_string_pretty(&hits)?)
                }
                explain::DiagramFormat::Mermaid | explain::DiagramFormat::Dot if hits.len() > 1 => {
                    let ids: Vec<&str> = hits.iter().map(|f| f.id.as_str()).collect();
                    bail!(
                        "{} findings match; pick one id for a single diagram: {}",
                        hits.len(),
                        ids.join(", ")
                    );
                }
                _ => {
                    for (k, f) in hits.iter().enumerate() {
                        if k > 0 {
                            println!();
                        }
                        print!("{}", explain::render(f, format));
                    }
                }
            }
        }
    }
    Ok(())
}
