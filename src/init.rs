//! `snout init`: infer elements and rules from the current graph, each backed by numbers.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;
use indexmap::IndexMap;
use rustc_hash::FxHashMap;
use serde::Serialize;

use crate::config::{Config, Element, Rule, RuleKind, Severity};
use crate::elements::Elements;
use crate::graph::{Graph, Target, file_name, parent_dir};
use crate::project::Project;

#[derive(Debug, Serialize)]
pub struct Proposal {
    pub rule: Rule,
    /// Current violations if the rule were enabled (they go into the baseline).
    pub violations: usize,
    pub evidence: String,
    /// `convention`: learned from this code. `default`: a generic rule proposed for every repo.
    pub basis: &'static str,
}

#[derive(Debug, Serialize)]
pub struct InitResult {
    pub elements: IndexMap<String, Element>,
    pub proposals: Vec<Proposal>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

fn singular(s: &str) -> String {
    let s = s.to_lowercase();
    if let Some(x) = s.strip_suffix("ies") {
        format!("{x}y")
    } else if let Some(x) = s.strip_suffix('s') {
        x.to_string()
    } else {
        s
    }
}

/// A capture name may hold only letters, digits and `_` (`feature-flag` → `feature_flag`).
fn capture(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .collect()
}

/// Folders that are routing syntax (`(group)`, `[param]`, `@slot`), not a unit of the codebase.
fn is_route_syntax(dir: &str) -> bool {
    dir.split('/')
        .any(|seg| seg.starts_with(['(', '[', '@', '+', '_']))
}

fn rule(id: &str, kind: RuleKind, why: &str, fix: Option<&str>) -> Rule {
    Rule {
        id: id.into(),
        severity: Severity::Error,
        why: Some(why.into()),
        fix: fix.map(String::from),
        decided: Some("snout init".into()),
        kind,
        tests: vec![],
    }
}

/// Package-relative directory of a file.
fn rel_in_pkg(g: &Graph, i: usize) -> &str {
    let p = g.path(i);
    match g.package_of(i) {
        Some(pk) if !pk.dir.is_empty() => {
            p.strip_prefix(&pk.dir).unwrap_or(p).trim_start_matches('/')
        }
        _ => p,
    }
}

pub fn infer(p: &mut Project) -> Result<InitResult> {
    let g = &mut p.graph;
    let mut elements: IndexMap<String, Element> = IndexMap::new();

    // 1. Workspace groups: apps/*, packages/* with 2+ packages.
    let mut groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (pi, pk) in g.packages.iter().enumerate() {
        if pk.dir.is_empty() {
            continue;
        }
        let parent = parent_dir(&pk.dir);
        if !parent.is_empty() && !parent.contains('/') {
            groups.entry(parent.to_string()).or_default().push(pi);
        }
    }
    let groups: BTreeMap<String, Vec<usize>> =
        groups.into_iter().filter(|(_, v)| v.len() >= 2).collect();

    // 2. Unit folders: a package-relative folder with 3+ subfolders holding code, shared by 2+ packages of a group.
    let mut unit_dirs: BTreeMap<(String, String), BTreeSet<usize>> = BTreeMap::new(); // (group, rel dir) -> packages
    let mut unit_children: BTreeMap<(String, String), usize> = BTreeMap::new();
    for (group, pkgs) in &groups {
        for &pi in pkgs {
            let mut children: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
            for i in 0..g.files.len() {
                if g.file_pkg[i] != Some(pi) {
                    continue;
                }
                let rel = rel_in_pkg(g, i);
                let segs: Vec<&str> = rel.split('/').collect();
                for d in 1..segs.len().saturating_sub(1) {
                    let parent = segs[..d].join("/");
                    children
                        .entry(parent)
                        .or_default()
                        .insert(segs[d].to_string());
                }
            }
            for (dir, ch) in children {
                if ch.len() >= 3 && dir.split('/').count() <= 2 && !is_route_syntax(&dir) {
                    unit_dirs
                        .entry((group.clone(), dir.clone()))
                        .or_default()
                        .insert(pi);
                    *unit_children.entry((group.clone(), dir)).or_default() += ch.len();
                }
            }
        }
    }
    let mut unit_elements: Vec<(String, String, String)> = Vec::new(); // (name, group, dir)
    for (group, pkgs) in &groups {
        // Best unit dir per group: the one most packages share, then most children; skip generic `src`.
        let best = unit_dirs
            .iter()
            .filter(|((gr, d), ps)| {
                gr == group
                    && ps.len() * 2 >= pkgs.len().min(6)
                    && d != "src"
                    && file_name(d) != "lib"
            })
            .max_by_key(|((gr, d), ps)| {
                (
                    ps.len(),
                    unit_children
                        .get(&(gr.clone(), d.clone()))
                        .copied()
                        .unwrap_or(0),
                )
            });
        if let Some(((_, dir), _)) = best {
            let name = singular(file_name(dir));
            if !elements.contains_key(&name) {
                let gname = singular(group);
                elements.insert(
                    name.clone(),
                    Element::Path(format!(
                        "{group}/{{{}}}/{dir}/{{{}}}/**",
                        capture(&gname),
                        capture(&name)
                    )),
                );
                unit_elements.push((name, group.clone(), dir.clone()));
            }
        }
    }
    // Single project (no apps/*, packages/* groups): unit folders of the root package itself.
    if groups.is_empty() {
        let mut children: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for f in &g.files {
            let segs: Vec<&str> = f.path.split('/').collect();
            for d in 1..segs.len().saturating_sub(1) {
                children
                    .entry(segs[..d].join("/"))
                    .or_default()
                    .insert(segs[d].to_string());
            }
        }
        let mut cands: Vec<(String, usize)> = children
            .into_iter()
            .filter(|(d, ch)| {
                ch.len() >= 3
                    && d.split('/').count() <= 3
                    && file_name(d) != "lib"
                    && file_name(d) != "app"
                    && file_name(d) != "pages"
                    && !is_route_syntax(d)
            })
            .map(|(d, ch)| (d, ch.len()))
            .collect();
        cands.sort_by_key(|(d, n)| (std::cmp::Reverse(*n), d.clone()));
        let mut chosen: Vec<String> = Vec::new();
        for (dir, _) in cands {
            if chosen.len() >= 2
                || chosen
                    .iter()
                    .any(|c| dir.starts_with(&format!("{c}/")) || c.starts_with(&format!("{dir}/")))
            {
                continue;
            }
            chosen.push(dir);
        }
        for dir in chosen {
            let name = if dir == "src" {
                "area".to_string()
            } else {
                singular(file_name(&dir))
            };
            if !elements.contains_key(&name) {
                elements.insert(
                    name.clone(),
                    Element::Path(format!("{dir}/{{{}}}/**", capture(&name))),
                );
                unit_elements.push((name, String::new(), dir));
            }
        }
    }
    for group in groups.keys() {
        let gname = singular(group);
        elements
            .entry(gname.clone())
            .or_insert_with(|| Element::Path(format!("{group}/{{{}}}/**", capture(&gname))));
    }
    g.set_elements(Elements::compile(&elements)?);

    let mut proposals = Vec::new();
    let group_names: Vec<String> = groups.keys().map(|k| singular(k)).collect();

    // Instance edges between elements.
    let mut inst_edges: FxHashMap<(usize, usize), usize> = FxHashMap::default(); // (elem, elem) -> cross-instance file edges
    let mut inst_witness: FxHashMap<(usize, usize), String> = FxHashMap::default();
    for i in 0..g.files.len() {
        let Some(a) = g.file_elem[i].clone() else {
            continue;
        };
        for (t, _) in g.deps(i, false) {
            let Some(b) = g.file_elem[t].as_ref() else {
                continue;
            };
            if a.elem == b.elem && a.captures == b.captures {
                continue;
            }
            *inst_edges.entry((a.elem, b.elem)).or_default() += 1;
            inst_witness
                .entry((a.elem, b.elem))
                .or_insert_with(|| format!("{} → {}", g.path(i), g.path(t)));
        }
    }
    let count_files = |e: usize| {
        g.file_elem
            .iter()
            .filter(|m| m.as_ref().is_some_and(|m| m.elem == e))
            .count()
    };

    // 3. Group independence and direction.
    for gn in &group_names {
        let Some(e) = g.elements.index_of(gn) else {
            continue;
        };
        let n = inst_edges.get(&(e, e)).copied().unwrap_or(0);
        let instances: BTreeSet<String> = (0..g.files.len())
            .filter_map(|i| {
                g.file_elem[i]
                    .as_ref()
                    .filter(|m| m.elem == e)
                    .map(|m| m.instance_label(&g.elements))
            })
            .collect();
        if instances.len() >= 2 && n <= 2 {
            proposals.push(Proposal {
                rule: rule(
                    &format!("{gn}s-independent"),
                    RuleKind::Imports {
                        from: gn.clone(),
                        allow: None,
                        forbid: vec![gn.clone()],
                        include_type_imports: true,
                        except: vec![],
                    },
                    &format!("Each {gn} stands alone; sharing code goes through a package."),
                    Some("Move the shared code into a package and import it from there."),
                ),
                violations: n,
                evidence: format!("{n} imports between the {} {gn}s today", instances.len()),
                basis: "convention",
            });
        }
        for other in &group_names {
            if other == gn {
                continue;
            }
            let Some(o) = g.elements.index_of(other) else {
                continue;
            };
            let fwd = inst_edges.get(&(e, o)).copied().unwrap_or(0);
            let back = inst_edges.get(&(o, e)).copied().unwrap_or(0);
            if fwd == 0 && back >= 5 {
                proposals.push(Proposal {
                    rule: rule(
                        &format!("{gn}s-never-import-{other}s"),
                        RuleKind::Imports {
                            from: gn.clone(),
                            allow: None,
                            forbid: vec![other.clone()],
                            include_type_imports: true,
                            except: vec![],
                        },
                        &format!("Dependencies point from {other}s to {gn}s, never back."),
                        None,
                    ),
                    violations: 0,
                    evidence: format!("{back} imports from {other}s into {gn}s, 0 the other way"),
                    basis: "convention",
                });
            }
        }
    }

    // 4. Unit elements: isolation or entry-only access.
    for (name, _, dir) in &unit_elements {
        let Some(e) = g.elements.index_of(name) else {
            continue;
        };
        let mut cross = 0;
        let mut via_index = 0;
        for i in 0..g.files.len() {
            let Some(a) = g.file_elem[i].clone() else {
                continue;
            };
            for (t, _) in g.deps(i, true) {
                let Some(b) = g.file_elem[t].as_ref().filter(|m| m.elem == e) else {
                    continue;
                };
                if a.elem == b.elem && a.captures == b.captures {
                    continue;
                }
                cross += 1;
                let rel = g
                    .path(t)
                    .strip_prefix(&b.root)
                    .unwrap_or("")
                    .trim_start_matches('/');
                if rel.starts_with("index.") {
                    via_index += 1;
                }
            }
        }
        let files = count_files(e);
        if cross >= 10 && via_index * 10 >= cross * 8 {
            proposals.push(Proposal {
                rule: rule(&format!("{name}-entrypoint"), RuleKind::Entrypoint { element: name.clone(), entry: vec!["index.ts".into(), "index.tsx".into()] },
                    &format!("A {name} exposes its API through index.ts; its files are private."), None),
                violations: cross - via_index,
                evidence: format!("{via_index} of {cross} imports into {name}s from outside already go through index.ts"),
                basis: "convention",
            });
        } else if cross > 0 {
            let others = inst_edges.get(&(e, e)).copied().unwrap_or(0);
            let share = 100 * via_index / cross.max(1);
            let _ = (others, share, dir, files);
        }
    }

    // 4b. Single project: each unit's observed dependencies become its allow list, when it uses few of its peers.
    if groups.is_empty() {
        for (name, _, dir) in &unit_elements {
            let Some(e) = g.elements.index_of(name) else {
                continue;
            };
            let mut targets: BTreeMap<String, BTreeSet<String>> = BTreeMap::new(); // instance root -> allowed target globs
            let mut sizes: BTreeMap<String, usize> = BTreeMap::new();
            for i in 0..g.files.len() {
                let Some(a) = g.file_elem[i].as_ref().filter(|m| m.elem == e) else {
                    continue;
                };
                *sizes.entry(a.root.clone()).or_default() += 1;
                let set = targets.entry(a.root.clone()).or_default();
                for (t, _) in g.deps(i, false) {
                    match g.file_elem[t].as_ref() {
                        Some(b) if b.elem == e && b.root == a.root => {}
                        Some(b) if b.elem == e => {
                            set.insert(format!("{}/**", b.root));
                        }
                        _ => {
                            // Outside any unit: allow its folder, so new helpers next to it are fine.
                            let d = parent_dir(g.path(t));
                            set.insert(if d.is_empty() {
                                g.path(t).to_string()
                            } else {
                                format!("{d}/*")
                            });
                        }
                    }
                }
            }
            let peers = targets.len();
            for (root, allowed) in &targets {
                let peer_deps = allowed.iter().filter(|a| a.ends_with("/**")).count();
                if sizes[root] < 3 || peers < 4 || peer_deps * 2 > peers - 1 {
                    continue;
                }
                let unit = file_name(root);
                let mut allow: Vec<String> = allowed.iter().cloned().collect();
                allow.sort();
                proposals.push(Proposal {
                    rule: rule(&format!("{unit}-dependencies"), RuleKind::Imports { from: format!("{root}/**"), allow: Some(allow.clone()), forbid: vec![], include_type_imports: false, except: vec![] },
                        &format!("`{root}` depends on a fixed set of {name}s; new dependencies are a design decision."),
                        Some("If the new dependency is intended, add it to this rule's allow list.")),
                    violations: 0,
                    evidence: format!("{} files in `{root}` import {peer_deps} of the other {} {name}s under `{dir}`", sizes[root], peers - 1),
                    basis: "convention",
                });
            }
        }
    }

    // 5. Package entrypoints: importers from other packages use the package root, not deep paths.
    if let Some(e) = group_names
        .iter()
        .find(|n| n.as_str() == "package")
        .and_then(|n| g.elements.index_of(n))
    {
        let mut deep = 0;
        let mut total = 0;
        let mut entry_files: BTreeMap<String, usize> = BTreeMap::new();
        for ed in &g.edges {
            let Target::File(t) = ed.target else { continue };
            let Some(tm) = g.file_elem[t].as_ref().filter(|m| m.elem == e) else {
                continue;
            };
            if g.file_pkg[ed.from] == g.file_pkg[t] {
                continue;
            }
            total += 1;
            let pkg = crate::graph::package_name(&ed.specifier);
            if ed.specifier.len() > pkg.len() {
                deep += 1;
            } else {
                let rel = g
                    .path(t)
                    .strip_prefix(&tm.root)
                    .unwrap_or("")
                    .trim_start_matches('/');
                *entry_files.entry(rel.to_string()).or_default() += 1;
            }
        }
        if total >= 10 && deep * 10 <= total {
            let entries: Vec<String> = entry_files.keys().cloned().collect();
            proposals.push(Proposal {
                rule: rule("package-entrypoint", RuleKind::Entrypoint { element: "package".into(), entry: entries.clone() },
                    "Packages are used through their public entry; deep imports break when internals move.", Some("Import from the package root and export what you need from its entry.")),
                violations: deep,
                evidence: format!("{} of {total} cross-package imports use the package root ({})", total - deep, entries.join(", ")),
                basis: "convention",
            });
        }
    }

    // 5b. Per package: every importer from another package uses the package root.
    {
        let mut per: BTreeMap<usize, (usize, usize, BTreeSet<String>, BTreeSet<String>)> =
            BTreeMap::new(); // pkg -> (total, deep, entry files, importer pkgs)
        for ed in &g.edges {
            let Target::File(t) = ed.target else { continue };
            let (Some(tp), Some(fp)) = (g.file_pkg[t], g.file_pkg[ed.from]) else {
                continue;
            };
            if tp == fp || g.packages[tp].dir.is_empty() {
                continue;
            }
            let e = per.entry(tp).or_default();
            e.0 += 1;
            e.3.insert(g.packages[fp].name.clone());
            let pkg = crate::graph::package_name(&ed.specifier);
            if ed.specifier.len() > pkg.len() {
                e.1 += 1;
            } else {
                let dir = &g.packages[tp].dir;
                e.2.insert(
                    g.path(t)
                        .strip_prefix(dir.as_str())
                        .unwrap_or("")
                        .trim_start_matches('/')
                        .to_string(),
                );
            }
        }
        let has_global = proposals.iter().any(|p| p.rule.id == "package-entrypoint");
        for (tp, (total, deep, entries, importers)) in per {
            if has_global || deep > 0 || total < 5 || entries.len() != 1 {
                continue;
            }
            let pk = &g.packages[tp];
            let short = pk.name.rsplit('/').next().unwrap_or(&pk.name);
            proposals.push(Proposal {
                rule: rule(
                    &format!("{short}-entrypoint"),
                    RuleKind::Entrypoint {
                        element: format!("{}/**", pk.dir),
                        entry: entries.iter().cloned().collect(),
                    },
                    &format!("{} is used only through its public entry.", pk.name),
                    Some(&format!(
                        "Import from `{}` and export what you need from its entry.",
                        pk.name
                    )),
                ),
                violations: 0,
                evidence: format!(
                    "all {total} imports from {} other packages use `{}`",
                    importers.len(),
                    pk.name
                ),
                basis: "convention",
            });
        }
    }

    // 6. Framework-free libraries: a library package that never imports UI frameworks used across the repo.
    let frameworks = [
        "react",
        "react-dom",
        "next",
        "@trpc/server",
        "@trpc/client",
        "urql",
        "@tanstack/react-query",
    ];
    let mut pkg_uses: FxHashMap<usize, BTreeSet<String>> = FxHashMap::default();
    let mut pkg_files: FxHashMap<usize, usize> = FxHashMap::default();
    for i in 0..g.files.len() {
        let Some(pi) = g.file_pkg[i] else { continue };
        *pkg_files.entry(pi).or_default() += 1;
        for &ei in &g.out[i] {
            if let Target::External(x) = &g.edges[ei].target {
                pkg_uses.entry(pi).or_default().insert(x.clone());
            }
        }
    }
    let lib_group = groups
        .iter()
        .find(|(k, _)| k.as_str() == "packages")
        .map(|(_, v)| v.clone())
        .unwrap_or_default();
    for pi in lib_group {
        let uses = pkg_uses.get(&pi).cloned().unwrap_or_default();
        if pkg_files.get(&pi).copied().unwrap_or(0) < 10 {
            continue;
        }
        let used_elsewhere: Vec<&str> = frameworks
            .iter()
            .copied()
            .filter(|f| {
                !uses.contains(*f)
                    && pkg_uses.values().filter(|u| u.contains(*f)).count() * 4 >= g.packages.len()
            })
            .collect();
        if used_elsewhere.is_empty() || uses.iter().any(|u| u == "react") {
            continue;
        }
        let pk = &g.packages[pi];
        let short = pk.name.rsplit('/').next().unwrap_or(&pk.name);
        proposals.push(Proposal {
            rule: rule(
                &format!("{short}-framework-free"),
                RuleKind::Imports {
                    from: format!("{}/**", pk.dir),
                    allow: None,
                    forbid: used_elsewhere.iter().map(|f| format!("npm:{f}")).collect(),
                    include_type_imports: true,
                    except: vec![],
                },
                &format!(
                    "{} is plain TypeScript; keep UI and server frameworks out.",
                    pk.name
                ),
                None,
            ),
            violations: 0,
            evidence: format!(
                "{} files, none import {}, which {} other packages use",
                pkg_files[&pi],
                used_elsewhere.join(", "),
                pkg_uses
                    .values()
                    .filter(|u| u.contains(used_elsewhere[0]))
                    .count()
            ),
            basis: "convention",
        });
    }

    // 7. Folder direction inside a package: top-level folders A, B where B imports A a lot and A never imports B.
    let mut dir_edges: FxHashMap<(usize, String, String), usize> = FxHashMap::default();
    let mut dir_files: FxHashMap<(usize, String), usize> = FxHashMap::default();
    let top_dir = |g: &Graph, i: usize| -> Option<String> {
        let rel = rel_in_pkg(g, i);
        let segs: Vec<&str> = rel.split('/').collect();
        if segs.len() >= 3 && segs[0] == "src" {
            Some(format!("src/{}", segs[1]))
        } else {
            None
        }
    };
    for i in 0..g.files.len() {
        let (Some(pi), Some(a)) = (g.file_pkg[i], top_dir(g, i)) else {
            continue;
        };
        *dir_files.entry((pi, a.clone())).or_default() += 1;
        for (t, _) in g.deps(i, true) {
            if g.file_pkg[t] != Some(pi) {
                continue;
            }
            if let Some(b) = top_dir(g, t)
                && a != b
            {
                *dir_edges.entry((pi, a.clone(), b)).or_default() += 1;
            }
        }
    }
    let mut dir_props: Vec<(usize, Proposal)> = Vec::new();
    for ((pi, a, b), n) in &dir_edges {
        let back = dir_edges
            .get(&(*pi, b.clone(), a.clone()))
            .copied()
            .unwrap_or(0);
        let (fa, fb) = (
            dir_files.get(&(*pi, a.clone())).copied().unwrap_or(0),
            dir_files.get(&(*pi, b.clone())).copied().unwrap_or(0),
        );
        // `a` imports `b` n times; `b` never imports `a`.
        let entry_layer =
            |d: &str| d.ends_with("/pages") || d.ends_with("/app") || d.ends_with("/routes");
        if back == 0 && *n >= 10 && fa >= 5 && fb >= 5 && !entry_layer(a) && !entry_layer(b) {
            let pk = &g.packages[*pi];
            let pre = if pk.dir.is_empty() {
                String::new()
            } else {
                format!("{}/", pk.dir)
            };
            let from = format!("{pre}{b}/**");
            let to = format!("{pre}{a}/**");
            let short = pk.name.rsplit('/').next().unwrap_or(&pk.name);
            dir_props.push((*n, Proposal {
                rule: rule(&format!("{short}-{}-not-{}", file_name(b), file_name(a)), RuleKind::Imports { from, allow: None, forbid: vec![to], include_type_imports: false, except: vec![] },
                    &format!("In {}, `{a}` depends on `{b}`; the reverse would create a cycle between them.", pk.name), None),
                violations: 0,
                evidence: format!("{n} imports from `{a}` into `{b}`, 0 back ({fa} and {fb} files)"),
                basis: "convention",
            }));
        }
    }
    dir_props.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
    // An allow list on the same folder already forbids everything it does not name.
    let allow_froms: BTreeSet<String> = proposals
        .iter()
        .filter_map(|p| match &p.rule.kind {
            RuleKind::Imports {
                from,
                allow: Some(_),
                ..
            } => Some(from.clone()),
            _ => None,
        })
        .collect();
    dir_props.retain(|(_, p)| match &p.rule.kind {
        RuleKind::Imports { from, .. } => !allow_froms.contains(from),
        _ => true,
    });
    proposals.extend(dir_props.into_iter().take(12).map(|(_, p)| p));

    // 8. Test code stays out of application code.
    let test_imports = g
        .edges
        .iter()
        .filter(|e| matches!(&e.target, Target::Unscanned(p) if crate::scan::is_test_path(p)))
        .count();
    proposals.push(Proposal {
        rule: rule(
            "no-test-imports",
            RuleKind::Imports {
                from: "**".into(),
                allow: None,
                forbid: crate::scan::TEST_GLOBS
                    .iter()
                    .filter(|g| !g.contains("stories"))
                    .map(|g| g.to_string())
                    .collect(),
                include_type_imports: true,
                except: crate::scan::TEST_GLOBS
                    .iter()
                    .map(|g| g.to_string())
                    .collect(),
            },
            "Test helpers must not ship in application code.",
            None,
        ),
        violations: test_imports,
        evidence: format!(
            "{} import test code today",
            crate::report::plural(test_imports, "application file")
        ),
        basis: "convention",
    });

    // 9. Cycles.
    let sccs = crate::rules::file_sccs(g, None);
    proposals.push(Proposal {
        rule: rule(
            "no-cycles",
            RuleKind::Cycles {
                scope: None,
                level: crate::config::CycleLevel::File,
            },
            "Import cycles make load order fragile and modules impossible to understand alone.",
            Some("Move the shared piece into its own file that both sides import."),
        ),
        violations: sccs.len(),
        evidence: format!(
            "{} cycles today ({} files involved)",
            sccs.len(),
            sccs.iter().map(|c| c.len()).sum::<usize>()
        ),
        basis: "convention",
    });

    // 10. Junk-drawer folder names.
    let banned = [
        "utils",
        "helpers",
        "misc",
        "common",
        "stuff",
        "shared-utils",
    ];
    let mut dirs: BTreeSet<&str> = BTreeSet::new();
    for f in &g.files {
        dirs.insert(parent_dir(&f.path));
    }
    let existing = dirs
        .iter()
        .filter(|d| banned.contains(&file_name(d)))
        .count();
    proposals.push(Proposal {
        rule: rule("no-junk-drawers", RuleKind::Folders { scope: "**".into(), max_files: None, banned_names: banned.iter().map(|s| s.to_string()).collect() },
            "Folders named after what files are (utils, helpers) collect unrelated code; name folders after what they do.", None),
        violations: existing,
        evidence: format!("{existing} folders with these names today, out of {}", dirs.len()),
        basis: "convention",
    });
    let mut per_dir: BTreeMap<&str, usize> = BTreeMap::new();
    for f in &g.files {
        *per_dir.entry(parent_dir(&f.path)).or_default() += 1;
    }
    let mut counts: Vec<usize> = per_dir.values().copied().collect();
    counts.sort();
    let p95 = counts.get(counts.len() * 95 / 100).copied().unwrap_or(20);
    let max = (p95 * 3 / 2).max(25);
    proposals.push(Proposal {
        rule: rule(
            "folder-size",
            RuleKind::Folders {
                scope: "**".into(),
                max_files: Some(max),
                banned_names: vec![],
            },
            "Large flat folders hide which files belong together.",
            None,
        ),
        violations: per_dir.values().filter(|n| **n > max).count(),
        evidence: format!("95% of folders hold at most {p95} files; limit set at {max}"),
        basis: "convention",
    });

    const DEFAULTS: &[&str] = &[
        "no-test-imports",
        "no-cycles",
        "no-junk-drawers",
        "folder-size",
    ];
    for prop in &mut proposals {
        if DEFAULTS.contains(&prop.rule.id.as_str()) {
            prop.basis = "default";
        }
    }
    // Too little code to learn from: keep only the generic defaults.
    let mut note = None;
    if g.files.len() < 15 {
        proposals.retain(|p| p.basis == "default");
        elements.clear();
        note = Some(format!(
            "Only {}: too little code to learn conventions from. Proposing generic defaults only; run `snout init` again once the project has some structure.",
            crate::report::plural(g.files.len(), "source file")
        ));
    }
    // Recompute exact violations for each proposal by running it.
    for prop in &mut proposals {
        if let Ok(found) = crate::rules::run_rule(&prop.rule, g) {
            prop.violations = found.len();
        }
    }
    Ok(InitResult {
        elements,
        proposals,
        note,
    })
}

pub fn render_text(r: &InitResult) -> String {
    let mut s = String::new();
    if let Some(n) = &r.note {
        s.push_str(&format!("{n}\n\n"));
    }
    s.push_str("Elements:\n");
    for (k, v) in &r.elements {
        s.push_str(&format!("  {k:<12} {}\n", v.path()));
    }
    s.push_str("\nProposed rules:\n");
    for (i, p) in r.proposals.iter().enumerate() {
        let status = if p.violations == 0 {
            "holds today".to_string()
        } else {
            format!(
                "{} today",
                crate::report::plural(p.violations, "existing violation")
            )
        };
        s.push_str(&format!(
            "  {}. {} [{}]  ({status})\n     {}\n     rule: {}\n",
            i + 1,
            p.rule.id,
            p.basis,
            p.evidence,
            summarize(&p.rule.kind)
        ));
        if let Some(w) = &p.rule.why {
            s.push_str(&format!("     why: {w}\n"));
        }
    }
    s
}

fn summarize(k: &RuleKind) -> String {
    match k {
        RuleKind::Imports {
            from,
            allow,
            forbid,
            ..
        } => {
            let mut s = format!("imports from `{from}`");
            if let Some(a) = allow {
                s.push_str(&format!(" may only reach [{}]", a.join(", ")));
            }
            if !forbid.is_empty() {
                s.push_str(&format!(" must not reach [{}]", forbid.join(", ")));
            }
            s
        }
        RuleKind::Entrypoint { element, entry } => format!(
            "`{element}` is imported only through [{}]",
            entry.join(", ")
        ),
        RuleKind::Cycles { .. } => "no import cycles".into(),
        RuleKind::Folders {
            max_files,
            banned_names,
            ..
        } => match max_files {
            Some(m) => format!("at most {m} files per folder"),
            None => format!("no folders named [{}]", banned_names.join(", ")),
        },
        RuleKind::Layers { order } => format!("layers {}", order.join(" → ")),
        RuleKind::Placement { must_be_in, .. } => format!("must be in [{}]", must_be_in.join(", ")),
    }
}

pub fn render_config(r: &InitResult, base: &Config) -> String {
    let mut s = String::from(
        "{\n  // Generated by `snout init`. Each rule lists the numbers it was inferred from.\n  // Edit freely; run `snout sniff --update-baseline` to accept existing violations.\n",
    );
    s.push_str("  \"$schema\": \"./.snout/schema.json\",\n");
    if !base.exclude.is_empty() {
        s.push_str(&format!(
            "  \"exclude\": {},\n",
            serde_json::to_string(&base.exclude).unwrap()
        ));
    }
    s.push_str("  \"elements\": {\n");
    let n = r.elements.len();
    for (i, (k, v)) in r.elements.iter().enumerate() {
        s.push_str(&format!(
            "    {}: {}{}\n",
            serde_json::to_string(k).unwrap(),
            serde_json::to_string(v).unwrap(),
            if i + 1 < n { "," } else { "" }
        ));
    }
    s.push_str("  },\n  \"rules\": [\n");
    let n = r.proposals.len();
    for (i, p) in r.proposals.iter().enumerate() {
        s.push_str(&format!(
            "    // {} ({})\n",
            p.evidence,
            if p.violations == 0 {
                "holds today".into()
            } else {
                format!(
                    "{} today",
                    crate::report::plural(p.violations, "existing violation")
                )
            }
        ));
        let body = serde_json::to_string_pretty(&p.rule).unwrap();
        let body = body
            .lines()
            .map(|l| format!("    {l}"))
            .collect::<Vec<_>>()
            .join("\n");
        s.push_str(&body);
        s.push_str(if i + 1 < n { ",\n" } else { "\n" });
    }
    s.push_str("  ],\n");
    s.push_str("  // Ubiquitous language: canonical term -> synonyms to avoid.\n  \"glossary\": { \"terms\": {} }\n}\n");
    s
}
