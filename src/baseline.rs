//! Baseline of accepted findings and known element dependencies, plus git diff scoping.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::finding::Finding;
use crate::graph::Graph;

pub const BASELINE_FILE: &str = ".snout/baseline.json";

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Baseline {
    pub version: u32,
    /// Fingerprints of accepted findings.
    pub findings: BTreeSet<String>,
    /// Element instance dependencies seen when the baseline was taken: "a -> b".
    pub element_edges: BTreeSet<String>,
    /// Element instances that existed when the baseline was taken.
    #[serde(default)]
    pub instances: BTreeSet<String>,
    /// Declarations that had a look-alike when the baseline was taken (`name:body hash` → their
    /// files), so a copy that joins them later is told apart from a template family.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub look_alikes: BTreeMap<String, Vec<String>>,
}

pub fn write(root: &Path, b: &Baseline) -> Result<()> {
    let p = root.join(BASELINE_FILE);
    std::fs::create_dir_all(p.parent().unwrap())?;
    std::fs::write(&p, serde_json::to_string_pretty(b)? + "\n")?;
    Ok(())
}

pub fn element_edges(g: &Graph) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for i in 0..g.files.len() {
        let Some(a) = g.instance_label(i) else {
            continue;
        };
        for (t, _) in g.deps(i, false) {
            if let Some(b) = g.instance_label(t)
                && a != b
            {
                out.insert(format!("{a} -> {b}"));
            }
        }
    }
    out
}

pub fn load(root: &Path) -> Result<Option<Baseline>> {
    let p = root.join(BASELINE_FILE);
    if !p.is_file() {
        return Ok(None);
    }
    let t = std::fs::read_to_string(&p)?;
    Ok(Some(
        serde_json::from_str(&t).with_context(|| format!("parsing {}", p.display()))?,
    ))
}

pub fn save(root: &Path, findings: &[Finding], g: &Graph) -> Result<Baseline> {
    let b = Baseline {
        version: 2,
        findings: findings.iter().map(|f| f.fingerprint.clone()).collect(),
        element_edges: element_edges(g),
        instances: (0..g.files.len())
            .filter_map(|i| g.instance_label(i))
            .collect(),
        look_alikes: crate::infer::look_alikes(g),
    };
    write(root, &b)?;
    Ok(b)
}

/// Another revision in the shape of a baseline, for judging new dependencies and new copies.
pub fn of_revision(g: &Graph) -> Baseline {
    Baseline {
        version: 2,
        findings: Default::default(),
        element_edges: element_edges(g),
        instances: (0..g.files.len())
            .filter_map(|i| g.instance_label(i))
            .collect(),
        look_alikes: crate::infer::all_decls(g),
    }
}

fn git(root: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .context("running git")?;
    if !out.status.success() {
        bail!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Where `root` sits inside its git repository: `apps/web/`, or empty at the top or outside git.
pub fn repo_prefix(root: &Path) -> String {
    git(root, &["rev-parse", "--show-prefix"])
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

pub fn verify_ref(root: &Path, r: &str) -> Result<()> {
    git(
        root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{r}^{{commit}}"),
        ],
    )
    .map(|_| ())
    .map_err(|_| anyhow::anyhow!("`{r}` is not a branch or commit in this repository"))
}

pub fn default_base(root: &Path) -> Result<String> {
    if let Ok(s) = git(
        root,
        &["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"],
    ) {
        return Ok(s.trim().trim_start_matches("refs/remotes/").to_string());
    }
    for b in ["main", "master", "origin/main", "origin/master"] {
        if git(root, &["rev-parse", "--verify", "--quiet", b]).is_ok() {
            return Ok(b.to_string());
        }
    }
    bail!("could not find a base branch (main, master, origin/HEAD); pass one: --diff <base>")
}

/// Files changed against `base` (committed, staged, unstaged, untracked), relative to `root`.
pub fn changed_files(root: &Path, base: &str) -> Result<BTreeSet<String>> {
    let (r1, r2) = (root.to_path_buf(), root.to_path_buf());
    let base = base.to_string();
    let diff = std::thread::spawn(move || {
        git(
            &r1,
            &["diff", "--name-only", "--relative", "--merge-base", &base],
        )
    });
    let untracked =
        std::thread::spawn(move || git(&r2, &["ls-files", "--others", "--exclude-standard"]));
    let mut out = BTreeSet::new();
    for l in [diff.join().unwrap()?, untracked.join().unwrap()?] {
        out.extend(l.lines().filter(|l| !l.is_empty()).map(String::from));
    }
    Ok(out)
}

pub fn touches(f: &Finding, changed: &BTreeSet<String>) -> bool {
    changed.contains(&f.file)
        || ((matches!(f.kind.as_str(), "cycles" | "folders" | "limits")
            || f.rule == "infer/duplicate-code")
            && f.related.iter().any(|r| changed.contains(r)))
}
