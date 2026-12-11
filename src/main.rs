mod baseline;
mod cache;
mod config;
mod elements;
mod explain;
mod finding;
mod graph;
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
        /// Set up coding agents: the snout skill (.claude/skills, .agents/skills) and Claude Code hooks.
        /// Alone, it does only that.
        #[arg(long)]
        agent: bool,
    },
    /// Hook entry points for coding agents (reads the hook payload on stdin).
    #[command(hide = true)]
    Hook {
        /// Agent: `claude` or `claude-stop`.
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

/// End of an agent turn: report every new finding (errors and warnings) in files the turn changed,
/// so warnings get an answer too. Claude Code continues the turn when this exits 2.
fn stop_hook(v: &serde_json::Value, cwd: &std::path::Path, t0: Instant) -> Result<()> {
    // Already continuing because of this hook: let the agent finish.
    if v.pointer("/stop_hook_active").and_then(|b| b.as_bool()) == Some(true) {
        return Ok(());
    }
    let dir = v
        .pointer("/cwd")
        .and_then(|c| c.as_str())
        .map(PathBuf::from)
        .unwrap_or(cwd.to_path_buf());
    let Some(cfg) = config::find_config(&dir) else {
        return Ok(());
    };
    let p = Project::load(&dir, Some(&cfg))?;
    let changed = match baseline::changed_files(&p.root, "HEAD") {
        Ok(c) if !c.is_empty() => c,
        _ => return Ok(()),
    };
    let edge_base = revision::load_base(&p, "HEAD")
        .ok()
        .map(|bp| baseline::of_revision(&bp.graph));
    let a = analyze_with(&p, true, None, edge_base)?;
    let mine: Vec<Finding> = a
        .findings
        .into_iter()
        .filter(|f| baseline::touches(f, &changed))
        .collect();
    if mine.is_empty() {
        return Ok(());
    }
    let sum = report::Summary {
        files: p.graph.files.len(),
        baselined: 0,
        suppressed: 0,
        filtered_out: 0,
        ms: t0.elapsed().as_millis(),
        repo_prefix: String::new(),
    };
    eprint!(
        "snout: before you finish, fix these or say why each is fine (errors must be fixed or carry an `snout-ignore <rule>: <reason>`):\n\n{}",
        report::render(&mine, report::Format::Agent, &sum, Some(15))
    );
    std::process::exit(2);
}

/// After a shell command: report errors in files changed since HEAD. Agents edit files
/// through the shell too (sed, scripts), and the edit hook never sees those.
fn shell_hook(v: &serde_json::Value, cwd: &std::path::Path, t0: Instant) -> Result<()> {
    let dir = v
        .pointer("/cwd")
        .and_then(|c| c.as_str())
        .map(PathBuf::from)
        .unwrap_or(cwd.to_path_buf());
    let Some(cfg) = config::find_config(&dir) else {
        return Ok(());
    };
    let p = Project::load(&dir, Some(&cfg))?;
    let changed = match baseline::changed_files(&p.root, "HEAD") {
        Ok(c) if !c.is_empty() => c,
        _ => return Ok(()),
    };
    let a = analyze(&p, true, None)?;
    let mine: Vec<Finding> = a
        .findings
        .into_iter()
        .filter(|f| f.severity == config::Severity::Error && baseline::touches(f, &changed))
        .collect();
    if mine.is_empty() {
        return Ok(());
    }
    let sum = report::Summary {
        files: p.graph.files.len(),
        baselined: 0,
        suppressed: 0,
        filtered_out: 0,
        ms: t0.elapsed().as_millis(),
        repo_prefix: String::new(),
    };
    eprint!(
        "snout found architecture issues in your uncommitted changes:\n\n{}",
        report::render(&mine, report::Format::Agent, &sum, Some(10))
    );
    std::process::exit(2);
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
            let base = match &diff {
                Some(b) if b.is_empty() => Some(baseline::default_base(&cwd)?),
                Some(b) => Some(b.clone()),
                None => None,
            };
            // Ask git for the changed files while the project loads.
            let changed_job = base.clone().map(|b| {
                let dir = cwd.clone();
                std::thread::spawn(move || {
                    baseline::verify_ref(&dir, &b)?;
                    baseline::changed_files(&dir, &b)
                })
            });
            let p = Project::load(&cwd, cli.config.as_deref())?;
            if let Some(prefix) = &rule {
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
            let wants_edges = !p.config.elements.is_empty()
                && p.config.infer.new_element_edge != config::Severity::Off;
            let wants_copies = p.config.infer.duplicate_code != config::Severity::Off;
            let edge_base = match &base {
                Some(b) if wants_edges || wants_copies => revision::load_base(&p, b)
                    .ok()
                    .map(|bp| baseline::of_revision(&bp.graph)),
                _ => None,
            };
            let mut a = analyze_with(&p, !no_baseline, rule.as_deref(), edge_base)?;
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
            if !paths.is_empty() {
                let root = std::fs::canonicalize(&p.root)?;
                let mut wanted = Vec::new();
                for path in &paths {
                    let abs = std::fs::canonicalize(cwd.join(path))
                        .map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
                    let rel = abs.strip_prefix(&root).map_err(|_| {
                        anyhow::anyhow!("{} is outside the project", path.display())
                    })?;
                    wanted.push(scan::to_slash(rel));
                }
                let before = a.findings.len();
                a.findings.retain(|f| {
                    wanted.iter().any(|w| {
                        w.is_empty() || f.file == *w || f.file.starts_with(&format!("{w}/"))
                    })
                });
                outside += before - a.findings.len();
            }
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
        Cmd::Init {
            write,
            force,
            json,
            agent,
        } => {
            if agent && !write && !json {
                for line in install::install(&cwd)? {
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
            if agent {
                for line in install::install(&p.root)? {
                    eprintln!("{line}");
                }
            }
        }
        Cmd::Hook { agent } => {
            if agent != "claude" && agent != "claude-stop" {
                bail!("unknown hook `{agent}` (supported: claude, claude-stop)");
            }
            let mut input = String::new();
            std::io::Read::read_to_string(&mut std::io::stdin(), &mut input)?;
            let v: serde_json::Value = serde_json::from_str(&input).unwrap_or_default();
            if agent == "claude-stop" {
                return stop_hook(&v, &cwd, t0);
            }
            let Some(file) = v.pointer("/tool_input/file_path").and_then(|f| f.as_str()) else {
                // A shell command may have edited files too: check errors in uncommitted changes.
                return shell_hook(&v, &cwd, t0);
            };
            let base_dir = v
                .pointer("/cwd")
                .and_then(|c| c.as_str())
                .map(PathBuf::from)
                .unwrap_or(cwd.clone());
            let file_buf = if std::path::Path::new(file).is_absolute() {
                PathBuf::from(file)
            } else {
                base_dir.join(file)
            };
            let file = file_buf.to_str().unwrap_or(file);
            let start = std::path::Path::new(file)
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or(cwd.clone());
            let Some(cfg) = config::find_config(&start) else {
                return Ok(());
            };
            let p = Project::load(&cwd, Some(&cfg))?;
            let canon = std::fs::canonicalize(file).unwrap_or_else(|_| PathBuf::from(file));
            let root = std::fs::canonicalize(&p.root)?;
            let Ok(rel) = canon.strip_prefix(&root) else {
                return Ok(());
            };
            let rel = scan::to_slash(rel);
            let a = analyze(&p, true, None)?;
            let only: std::collections::BTreeSet<String> = [rel.clone()].into();
            let mine: Vec<Finding> = a
                .findings
                .into_iter()
                .filter(|f| baseline::touches(f, &only))
                .collect();
            // Warnings stay out of the edit loop; errors interrupt it.
            if !mine.iter().any(|f| f.severity == config::Severity::Error) {
                return Ok(());
            }
            let sum = report::Summary {
                files: p.graph.files.len(),
                baselined: 0,
                suppressed: 0,
                filtered_out: 0,
                ms: t0.elapsed().as_millis(),
                repo_prefix: String::new(),
            };
            eprint!(
                "snout found architecture issues in {rel}:\n\n{}",
                report::render(&mine, report::Format::Agent, &sum, Some(10))
            );
            std::process::exit(2);
        }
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
