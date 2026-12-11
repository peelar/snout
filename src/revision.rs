//! The project as it was at another revision, for judging new dependencies in `sniff --diff`.

use anyhow::{Context, Result, bail};

use crate::graph::Graph;
use crate::project::Project;

/// The graph as it was at `base`: the working tree with changed files swapped for their `base`
/// contents. Resolution runs against the working tree, so unchanged imports resolve identically.
pub fn load_base(p: &Project, base: &str) -> Result<Project> {
    let git = |args: &[&str]| -> Result<String> {
        let o = std::process::Command::new("git")
            .args(args)
            .current_dir(&p.root)
            .output()
            .context("running git")?;
        if !o.status.success() {
            bail!(
                "git {} failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&o.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&o.stdout).into_owned())
    };
    let mb = git(&["merge-base", base, "HEAD"])
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| base.to_string());
    let status = git(&["diff", "--name-status", "--no-renames", "--relative", &mb])?;
    let untracked = git(&["ls-files", "--others", "--exclude-standard"])?;
    let prefix = git(&["rev-parse", "--show-prefix"])?.trim().to_string();
    let mut files: Vec<String> = p.graph.files.iter().map(|f| f.path.clone()).collect();
    let mut overrides: std::collections::HashMap<String, Option<String>> = Default::default();
    for l in untracked.lines() {
        overrides.insert(l.to_string(), None);
    }
    for l in status.lines() {
        let mut parts = l.splitn(2, '\t');
        let (st, path) = (
            parts.next().unwrap_or(""),
            parts.next().unwrap_or("").to_string(),
        );
        match st.chars().next() {
            Some('A') => {
                overrides.insert(path, None);
            }
            Some('M') | Some('D') | Some('T') => {
                let text = git(&["show", &format!("{mb}:{prefix}{path}")]).ok();
                overrides.insert(path, text);
            }
            _ => {}
        }
    }
    let ext_ok = |p: &str| {
        p.rsplit('.')
            .next()
            .is_some_and(|e| crate::scan::SOURCE_EXTS.contains(&e))
    };
    files.retain(|f| !matches!(overrides.get(f), Some(None)));
    for (path, text) in &overrides {
        if text.is_some()
            && !files.contains(path)
            && ext_ok(path)
            && !crate::scan::is_test_path(path)
        {
            files.push(path.clone());
        }
    }
    files.sort();
    let facts: Vec<_> = files
        .iter()
        .map(|f| match (overrides.get(f), p.graph.index.get(f)) {
            (Some(Some(text)), _) => crate::scan::parse_source(f, text),
            (None, Some(&ci)) => p.graph.files[ci].clone(),
            _ => crate::scan::parse_source(
                f,
                &std::fs::read_to_string(p.root.join(f)).unwrap_or_default(),
            ),
        })
        .collect();
    // Unchanged files resolve exactly as in the working tree: reuse those resolutions.
    let base_index: std::collections::HashMap<&str, usize> = files
        .iter()
        .enumerate()
        .map(|(i, f)| (f.as_str(), i))
        .collect();
    let res = p.graph.resolutions();
    let reuse: Vec<Option<Vec<(crate::graph::Target, bool)>>> = files
        .iter()
        .map(|f| {
            if overrides.contains_key(f) {
                return None;
            }
            let &ci = p.graph.index.get(f)?;
            res[ci]
                .iter()
                .map(|(t, ok)| match t {
                    crate::graph::Target::File(x) => base_index
                        .get(p.graph.path(*x))
                        .map(|&bi| (crate::graph::Target::File(bi), *ok)),
                    other => Some((other.clone(), *ok)),
                })
                .collect::<Option<Vec<_>>>()
        })
        .collect();
    let elements = crate::elements::Elements::compile(&p.config.elements)?;
    let graph = Graph::build_with(&p.root, facts, elements, Some(&reuse));
    Ok(Project {
        root: p.root.clone(),
        config_path: p.config_path.clone(),
        config: p.config.clone(),
        graph,
        timings: vec![],
    })
}
