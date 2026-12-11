//! Declared rules: imports, layers, cycles, entrypoint, placement, folders, element limits, glossary.

use std::collections::{BTreeMap, HashSet, VecDeque};

use anyhow::{Context, Result};
use globset::GlobMatcher;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::config::{Config, CycleLevel, Matcher, Rule, RuleKind, Severity};
use crate::elements::Selector;
use crate::finding::{Finding, Subgraph};
use crate::graph::{Graph, Target, file_stem, parent_dir};
use crate::naming;

pub fn run(cfg: &Config, g: &Graph) -> Result<Vec<Finding>> {
    let mut out = Vec::new();
    for rule in &cfg.rules {
        if rule.severity == Severity::Off {
            continue;
        }
        let found = run_rule(rule, g).with_context(|| format!("rule `{}`", rule.id))?;
        out.extend(
            found
                .into_iter()
                .map(|f| f.why(rule.why.as_ref()).fix_or(rule.fix.as_ref())),
        );
    }
    out.extend(element_limits(g));
    if let Some(gl) = &cfg.glossary {
        out.extend(naming::glossary(gl, g)?);
    }
    Ok(out)
}

trait FixOr {
    fn fix_or(self, f: Option<&String>) -> Self;
}
impl FixOr for Finding {
    fn fix_or(mut self, f: Option<&String>) -> Self {
        if let Some(f) = f {
            self.fix = Some(f.clone());
        }
        self
    }
}

/// Check every rule's `tests` examples. A failing example is a config error: the rule
/// does not say what its author meant.
pub fn check_examples(cfg: &crate::config::Config) -> Result<()> {
    use crate::config::RuleKind;
    let mut failures = Vec::new();
    for r in &cfg.rules {
        if r.tests.is_empty() {
            continue;
        }
        if !matches!(
            r.kind,
            RuleKind::Imports { .. } | RuleKind::Layers { .. } | RuleKind::Entrypoint { .. }
        ) {
            failures.push(format!(
                "rule `{}`: `tests` are supported only on imports, layers and entrypoint rules",
                r.id
            ));
            continue;
        }
        for t in &r.tests {
            let spec = vec![(
                t.file.clone(),
                t.imports.iter().cloned().collect::<Vec<_>>(),
            )];
            let g = Graph::synthetic(&spec, crate::elements::Elements::compile(&cfg.elements)?);
            let flagged = run_rule(r, &g)?.iter().any(|f| f.file == t.file);
            if flagged == t.ok {
                failures.push(format!(
                    "rule `{}`: {}{} should {}, but {}",
                    r.id,
                    t.file,
                    t.imports
                        .as_ref()
                        .map(|i| format!(" → {i}"))
                        .unwrap_or_default(),
                    if t.ok { "pass" } else { "be flagged" },
                    if t.ok { "is flagged" } else { "passes" }
                ));
            }
        }
    }
    if !failures.is_empty() {
        anyhow::bail!(
            "snout.jsonc: {} rule example(s) fail:\n  {}",
            failures.len(),
            failures.join("\n  ")
        );
    }
    Ok(())
}

pub fn run_rule(rule: &Rule, g: &Graph) -> Result<Vec<Finding>> {
    Ok(match &rule.kind {
        RuleKind::Imports {
            from,
            allow,
            forbid,
            include_type_imports,
            except,
        } => imports(
            rule,
            g,
            from,
            allow.as_deref(),
            forbid,
            *include_type_imports,
            except,
        )?,
        RuleKind::Layers { order } => layers(rule, g, order)?,
        RuleKind::Cycles { scope, level } => match level {
            CycleLevel::File => file_cycles(rule, g, scope.as_deref())?,
            CycleLevel::Element => element_cycles(rule, g)?,
        },
        RuleKind::Entrypoint { element, entry } => entrypoint(rule, g, element, entry)?,
        RuleKind::Placement {
            matcher,
            must_be_in,
        } => placement(rule, g, matcher, must_be_in)?,
        RuleKind::Folders {
            scope,
            max_files,
            banned_names,
        } => folders(rule, g, scope, *max_files, banned_names)?,
    })
}

fn node_id(path: &str) -> String {
    format!(
        "n{:x}",
        xxhash_rust::xxh3::xxh3_64(path.as_bytes()) & 0xffffff
    )
}

/// Short label for a file: last two path segments.
pub fn short(path: &str) -> String {
    let parts: Vec<&str> = path.rsplitn(3, '/').collect();
    match parts.len() {
        3 => format!("{}/{}", parts[1], parts[0]),
        _ => path.to_string(),
    }
}

fn instance_or_dir(g: &Graph, i: usize) -> String {
    g.instance_label(i)
        .unwrap_or_else(|| parent_dir(g.path(i)).to_string())
}

fn imports(
    rule: &Rule,
    g: &Graph,
    from: &str,
    allow: Option<&[String]>,
    forbid: &[String],
    include_type: bool,
    except: &[String],
) -> Result<Vec<Finding>> {
    let from_sel = Selector::parse(from, &g.elements)?;
    let except: Vec<Selector> = except
        .iter()
        .map(|s| Selector::parse(s, &g.elements))
        .collect::<Result<_>>()?;
    let allow: Option<Vec<(String, Selector)>> = allow
        .map(|a| {
            a.iter()
                .map(|s| Ok((s.clone(), Selector::parse(s, &g.elements)?)))
                .collect::<Result<_>>()
        })
        .transpose()?;
    let forbid: Vec<(String, Selector)> = forbid
        .iter()
        .map(|s| Ok((s.clone(), Selector::parse(s, &g.elements)?)))
        .collect::<Result<_>>()?;
    let allow_has_npm = allow
        .as_ref()
        .is_some_and(|a| a.iter().any(|(_, s)| matches!(s, Selector::Npm(_))));

    let mut out = Vec::new();
    // For evidence: how many source files of this selector import each target instance.
    let sources: Vec<usize> = (0..g.files.len())
        .filter(|&i| from_sel.matches_source(g.path(i)))
        .filter(|&i| !except.iter().any(|s| s.matches_source(g.path(i))))
        .collect();
    let mut reach: FxHashMap<String, FxHashSet<usize>> = FxHashMap::default();
    for &i in &sources {
        for (t, _) in g.deps(i, include_type) {
            let (ti, ii) = (instance_or_dir(g, t), instance_or_dir(g, i));
            if ti != ii {
                reach.entry(ti).or_default().insert(i);
            }
        }
    }

    for &i in &sources {
        let im = g.file_elem[i].as_ref();
        for &ei in &g.out[i] {
            let e = &g.edges[ei];
            if e.is_type && !include_type {
                continue;
            }
            let (bad, target_label, key): (Option<String>, String, String) = match &e.target {
                Target::File(t) => {
                    let tp = g.path(*t);
                    let tm = g.file_elem[*t].as_ref();
                    let same_instance = matches!((im, tm), (Some(a), Some(b)) if a.elem == b.elem && a.captures == b.captures);
                    let ip = g.path(i);
                    let forbidden = if same_instance {
                        None
                    } else {
                        forbid
                            .iter()
                            .find(|(_, s)| {
                                s.matches_file(tp, ip, tm, im) && !s.own_instance(tp, ip)
                            })
                            .map(|(n, _)| n.clone())
                    };
                    let not_allowed = match &allow {
                        Some(a)
                            if !same_instance
                                && !a.iter().any(|(_, s)| {
                                    s.matches_file(tp, ip, tm, im) || s.own_instance(tp, ip)
                                }) =>
                        {
                            Some("not in allow list".to_string())
                        }
                        _ => None,
                    };
                    let reason = forbidden
                        .map(|n| format!("forbidden target `{n}`"))
                        .or(not_allowed);
                    (reason, tp.to_string(), tp.to_string())
                }
                Target::External(pkg) => {
                    let forbidden = forbid
                        .iter()
                        .find(|(_, s)| s.matches_external(pkg))
                        .map(|(n, _)| n.clone());
                    let not_allowed = match &allow {
                        Some(a)
                            if allow_has_npm && !a.iter().any(|(_, s)| s.matches_external(pkg)) =>
                        {
                            Some("package not in allow list".to_string())
                        }
                        _ => None,
                    };
                    (
                        forbidden
                            .map(|n| format!("forbidden package `{n}`"))
                            .or(not_allowed),
                        pkg.clone(),
                        format!("npm:{pkg}"),
                    )
                }
                Target::Unscanned(p) => {
                    let forbidden = forbid
                        .iter()
                        .find(|(_, s)| {
                            matches!(s, Selector::Path(_)) && s.matches_file(p, g.path(i), None, im)
                        })
                        .map(|(n, _)| n.clone());
                    (
                        forbidden.map(|n| format!("forbidden target `{n}`")),
                        p.clone(),
                        p.clone(),
                    )
                }
                _ => (None, String::new(), String::new()),
            };
            let Some(reason) = bad else { continue };
            let src = g.path(i);
            let src_inst = instance_or_dir(g, i);
            let (tgt_inst, others) = match &e.target {
                Target::File(t) => {
                    let ti = instance_or_dir(g, *t);
                    // Count importers from outside the target's own instance: its own files always may import it.
                    let n = g
                        .importers(*t, include_type)
                        .filter(|(s, _)| {
                            sources.binary_search(s).is_ok() && instance_or_dir(g, *s) != ti
                        })
                        .map(|(s, _)| s)
                        .collect::<FxHashSet<_>>()
                        .len();
                    (instance_or_dir(g, *t), n)
                }
                _ => (target_label.clone(), 0),
            };
            let mut sg = Subgraph::default();
            let a = node_id(src);
            let b = node_id(&target_label);
            sg.bad_node(&a, &short(src)).node(&b, &short(&target_label));
            sg.edge(&a, &b, Some(format!("✖ {}", reason)), true);
            sg.group(&src_inst, vec![a.clone()]);
            if tgt_inst != src_inst {
                sg.group(&tgt_inst, vec![b.clone()]);
            } else if let Some(gr) = sg.groups.last_mut() {
                gr.members.push(b.clone());
            }
            let evidence = if matches!(e.target, Target::Unscanned(_)) {
                format!(
                    "`{target_label}` is outside the analyzed code (test, generated or excluded)"
                )
            } else if matches!(e.target, Target::File(_)) {
                if others == 1 {
                    format!("this is the only file outside `{tgt_inst}` that imports it")
                } else {
                    format!("{others} files outside `{tgt_inst}` import it")
                }
            } else {
                format!("package `{target_label}`")
            };
            out.push(
                Finding::new(
                    &rule.id,
                    "imports",
                    rule.severity,
                    src,
                    e.line,
                    e.col,
                    format!("imports `{}` ({reason})", target_label),
                    &[&key],
                )
                .evidence(evidence)
                .related(vec![target_label.clone()])
                .graph(sg),
            );
        }
    }
    Ok(out)
}

fn layers(rule: &Rule, g: &Graph, order: &[String]) -> Result<Vec<Finding>> {
    let sels: Vec<Selector> = order
        .iter()
        .map(|s| Selector::parse(s, &g.elements))
        .collect::<Result<_>>()?;
    let layer_of = |i: usize| sels.iter().position(|s| s.matches_source(g.path(i)));
    let layer_idx: Vec<Option<usize>> = (0..g.files.len()).map(layer_of).collect();
    let mut out = Vec::new();
    for (i, li) in layer_idx.iter().enumerate() {
        let Some(li) = *li else { continue };
        for (t, e) in g.deps(i, false) {
            let Some(lt) = layer_idx[t] else { continue };
            if lt < li {
                let src = g.path(i);
                let tp = g.path(t);
                let mut sg = Subgraph {
                    direction: Some("TB".into()),
                    ..Default::default()
                };
                for w in order.windows(2) {
                    sg.node(&format!("L_{}", w[0]), &w[0])
                        .node(&format!("L_{}", w[1]), &w[1]);
                    sg.edge(&format!("L_{}", w[0]), &format!("L_{}", w[1]), None, false);
                }
                if order.len() == 1 {
                    sg.node(&format!("L_{}", order[0]), &order[0]);
                }
                sg.edge(
                    &format!("L_{}", order[li]),
                    &format!("L_{}", order[lt]),
                    Some(format!("✖ {} imports {}", short(src), short(tp))),
                    true,
                );
                out.push(
                    Finding::new(
                        &rule.id,
                        "layers",
                        rule.severity,
                        src,
                        e.line,
                        e.col,
                        format!(
                            "layer `{}` imports higher layer `{}` (`{}`)",
                            order[li], order[lt], tp
                        ),
                        &[tp],
                    )
                    .evidence(format!("declared order: {}", order.join(" → ")))
                    .related(vec![tp.to_string()])
                    .graph(sg),
                );
            }
        }
    }
    Ok(out)
}

/// Shortest cycle through `start` inside `members`, as a list of file indices.
fn shortest_cycle(g: &Graph, start: usize, members: &FxHashSet<usize>) -> Option<Vec<usize>> {
    let mut prev: FxHashMap<usize, usize> = FxHashMap::default();
    let mut q = VecDeque::new();
    q.push_back(start);
    let mut seen = FxHashSet::default();
    seen.insert(start);
    while let Some(n) = q.pop_front() {
        for (t, _) in g.deps(n, false) {
            if !members.contains(&t) {
                continue;
            }
            if t == start {
                let mut path = vec![n];
                let mut cur = n;
                while let Some(&p) = prev.get(&cur) {
                    path.push(p);
                    cur = p;
                }
                path.reverse();
                return Some(path);
            }
            if seen.insert(t) {
                prev.insert(t, n);
                q.push_back(t);
            }
        }
    }
    None
}

pub fn file_sccs(g: &Graph, scope: Option<&GlobMatcher>) -> Vec<Vec<usize>> {
    let mut pg = petgraph::graph::DiGraph::<usize, ()>::new();
    let nodes: Vec<_> = (0..g.files.len()).map(|i| pg.add_node(i)).collect();
    for i in 0..g.files.len() {
        if scope.is_some_and(|s| !s.is_match(g.path(i))) {
            continue;
        }
        for (t, e) in g.deps(i, false) {
            if e.is_dynamic || scope.is_some_and(|s| !s.is_match(g.path(t))) {
                continue;
            }
            pg.add_edge(nodes[i], nodes[t], ());
        }
    }
    petgraph::algo::tarjan_scc(&pg)
        .into_iter()
        .filter(|c| c.len() > 1)
        .map(|c| {
            let mut v: Vec<usize> = c.into_iter().map(|n| pg[n]).collect();
            v.sort_by(|a, b| g.path(*a).cmp(g.path(*b)));
            v
        })
        .collect()
}

fn file_cycles(rule: &Rule, g: &Graph, scope: Option<&str>) -> Result<Vec<Finding>> {
    let scope = scope.map(crate::scan::glob).transpose()?;
    let mut out = Vec::new();
    for scc in file_sccs(g, scope.as_ref()) {
        let members: FxHashSet<usize> = scc.iter().copied().collect();
        let start = scc[0];
        let Some(cycle) = shortest_cycle(g, start, &members) else {
            continue;
        };
        let paths: Vec<&str> = cycle.iter().map(|&i| g.path(i)).collect();
        let mut sg = Subgraph::default();
        for (k, &i) in cycle.iter().enumerate() {
            let next = cycle[(k + 1) % cycle.len()];
            sg.node(&node_id(g.path(i)), &short(g.path(i)));
            sg.node(&node_id(g.path(next)), &short(g.path(next)));
            let closing = k + 1 == cycle.len();
            sg.edge(
                &node_id(g.path(i)),
                &node_id(g.path(next)),
                Some(if closing {
                    "✖ closes cycle".into()
                } else {
                    "imports".into()
                }),
                closing,
            );
        }
        let first_edge = g
            .deps(start, false)
            .find(|(t, _)| *t == cycle[1 % cycle.len()])
            .map(|(_, e)| (e.line, e.col));
        let (line, col) = first_edge.unwrap_or((1, 1));
        let mut key: Vec<&str> = paths.clone();
        key.sort();
        let chain = paths
            .iter()
            .chain(std::iter::once(&paths[0]))
            .map(|p| short(p))
            .collect::<Vec<_>>()
            .join(" → ");
        out.push(
            Finding::new(
                &rule.id,
                "cycles",
                rule.severity,
                g.path(start),
                line,
                col,
                format!("import cycle: {chain}"),
                &key,
            )
            .evidence(format!(
                "shortest cycle has {} files; {} files are mutually reachable",
                cycle.len(),
                scc.len()
            ))
            .related(scc.iter().map(|&i| g.path(i).to_string()).collect())
            .graph(sg),
        );
    }
    Ok(out)
}

fn element_cycles(rule: &Rule, g: &Graph) -> Result<Vec<Finding>> {
    let mut idx: BTreeMap<String, usize> = BTreeMap::new();
    let mut labels = Vec::new();
    let mut pg = petgraph::graph::DiGraph::<String, ()>::new();
    let mut nodes = Vec::new();
    let mut witness: FxHashMap<(usize, usize), (usize, usize)> = FxHashMap::default();
    for i in 0..g.files.len() {
        let Some(a) = g.instance_label(i) else {
            continue;
        };
        for (t, _) in g.deps(i, false) {
            let Some(b) = g.instance_label(t) else {
                continue;
            };
            if a == b {
                continue;
            }
            let mut id = |l: &String, pg: &mut petgraph::graph::DiGraph<String, ()>| {
                *idx.entry(l.clone()).or_insert_with(|| {
                    labels.push(l.clone());
                    nodes.push(pg.add_node(l.clone()));
                    nodes.len() - 1
                })
            };
            let ai = id(&a, &mut pg);
            let bi = id(&b, &mut pg);
            if witness.insert((ai, bi), (i, t)).is_none() {
                pg.add_edge(nodes[ai], nodes[bi], ());
            }
        }
    }
    let mut out = Vec::new();
    for scc in petgraph::algo::tarjan_scc(&pg) {
        if scc.len() < 2 {
            continue;
        }
        let mut names: Vec<String> = scc.iter().map(|n| pg[*n].clone()).collect();
        names.sort();
        let ids: Vec<usize> = names.iter().map(|n| idx[n]).collect();
        let mut sg = Subgraph::default();
        let mut related = Vec::new();
        let mut first: Option<(usize, usize)> = None;
        for &a in &ids {
            for &b in &ids {
                if let Some(&(fi, ti)) = witness.get(&(a, b)) {
                    sg.node(&format!("E{a}"), &labels[a])
                        .node(&format!("E{b}"), &labels[b]);
                    sg.edge(
                        &format!("E{a}"),
                        &format!("E{b}"),
                        Some(format!("{} → {}", short(g.path(fi)), short(g.path(ti)))),
                        true,
                    );
                    related.push(g.path(fi).to_string());
                    first.get_or_insert((fi, ti));
                }
            }
        }
        let (fi, ti) = first.unwrap();
        let e = g
            .deps(fi, false)
            .find(|(t, _)| *t == ti)
            .map(|(_, e)| (e.line, e.col))
            .unwrap_or((1, 1));
        let key: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
        out.push(
            Finding::new(
                &rule.id,
                "cycles",
                rule.severity,
                g.path(fi),
                e.0,
                e.1,
                format!("element cycle: {}", names.join(" ⇄ ")),
                &key,
            )
            .related(related)
            .graph(sg),
        );
    }
    Ok(out)
}

fn entrypoint(rule: &Rule, g: &Graph, element: &str, entry: &[String]) -> Result<Vec<Finding>> {
    // `element` is an element name or an ad-hoc path pattern (`packages/x/**`).
    let adhoc;
    let (els, ei, file_elem): (
        &crate::elements::Elements,
        usize,
        Vec<Option<crate::elements::ElementMatch>>,
    ) = match g.elements.index_of(element) {
        Some(ei) => (&g.elements, ei, g.file_elem.clone()),
        None if element.contains('/') => {
            let mut m = indexmap::IndexMap::new();
            m.insert(
                element.to_string(),
                crate::config::Element::Path(element.to_string()),
            );
            adhoc = crate::elements::Elements::compile(&m)?;
            let fe = g.files.iter().map(|f| adhoc.match_path(&f.path)).collect();
            (&adhoc, 0, fe)
        }
        None => anyhow::bail!("unknown element `{element}`"),
    };
    let entries: Vec<String> = if entry.is_empty() {
        vec!["index.ts".into(), "index.tsx".into()]
    } else {
        entry.to_vec()
    };
    let entry_globs: Vec<GlobMatcher> = entries
        .iter()
        .map(|e| crate::scan::glob(e))
        .collect::<Result<_, _>>()?;
    let mut out = Vec::new();
    for t in 0..g.files.len() {
        let Some(tm) = file_elem[t].as_ref().filter(|m| m.elem == ei) else {
            continue;
        };
        let rel = g
            .path(t)
            .strip_prefix(&tm.root)
            .unwrap_or(g.path(t))
            .trim_start_matches('/');
        if entry_globs.iter().any(|m| m.is_match(rel)) {
            continue;
        }
        for (i, e) in g.importers(t, true) {
            let im = file_elem[i].as_ref();
            if im.is_some_and(|m| m.elem == tm.elem && m.captures == tm.captures) {
                continue;
            }
            let src = g.path(i);
            let tp = g.path(t);
            let inst = tm.instance_label(els);
            let mut sg = Subgraph::default();
            let (a, b, c) = (
                node_id(src),
                node_id(tp),
                format!("{}_entry", node_id(&tm.root)),
            );
            sg.bad_node(&a, &short(src))
                .node(&b, &short(tp))
                .node(&c, &entries[0]);
            sg.edge(&a, &b, Some("✖ deep import".into()), true);
            sg.group(&inst, vec![b.clone(), c.clone()]);
            out.push(
                Finding::new(
                    &rule.id,
                    "entrypoint",
                    rule.severity,
                    src,
                    e.line,
                    e.col,
                    format!("imports `{tp}` past the entry of `{inst}`"),
                    &[tp],
                )
                .fix_s(format!(
                    "Import from `{}/{}` and export what you need there.",
                    tm.root, entries[0]
                ))
                .related(vec![tp.to_string()])
                .graph(sg),
            );
        }
    }
    Ok(out)
}

pub fn matches(m: &Matcher, g: &Graph, i: usize) -> Result<Option<(String, u32)>> {
    let f = &g.files[i];
    let glob = crate::scan::glob;
    if let Some(s) = &m.scope
        && !glob(s)?.is_match(&f.path)
    {
        return Ok(None);
    }
    let mut why = Vec::new();
    let mut line = 1;
    if let Some(x) = &m.file_name {
        let name = crate::graph::file_name(&f.path);
        if !glob(x)?.is_match(name) {
            return Ok(None);
        }
        why.push(format!("its name `{name}` matches `{x}`"));
    }
    if let Some(x) = &m.extends {
        let gm = glob(x)?;
        match f
            .classes
            .iter()
            .find(|c| c.extends.as_deref().is_some_and(|e| gm.is_match(e)))
        {
            Some(c) => {
                line = c.line;
                why.push(format!(
                    "class {} extends {}",
                    c.name,
                    c.extends.as_deref().unwrap_or("")
                ))
            }
            None => return Ok(None),
        }
    }
    if let Some(x) = &m.calls {
        let gm = glob(x)?;
        match f.calls.iter().find(|c| gm.is_match(c.as_str())) {
            Some(c) => why.push(format!("calls {c}()")),
            None => return Ok(None),
        }
    }
    if let Some(x) = &m.exports {
        let gm = glob(x)?;
        match f.exports.iter().find(|e| gm.is_match(&e.name)) {
            Some(e) => {
                line = e.line;
                why.push(format!("exports {}", e.name))
            }
            None => return Ok(None),
        }
    }
    if let Some(x) = &m.imports {
        let npm = x.strip_prefix("npm:").or(if x.starts_with("node:") {
            Some(x.as_str())
        } else {
            None
        });
        let hit = if let Some(pkg) = npm {
            let gm = crate::scan::package_glob(pkg)?;
            g.out[i].iter().find_map(|&ei| match &g.edges[ei].target {
                Target::External(p) if gm.is_match(p) => {
                    line = g.edges[ei].line;
                    Some(p.clone())
                }
                _ => None,
            })
        } else {
            let gm = glob(x)?;
            g.deps(i, true)
                .find(|(t, _)| gm.is_match(g.path(*t)))
                .map(|(t, _)| g.path(t).to_string())
        };
        match hit {
            Some(h) => why.push(format!("imports {h}")),
            None => return Ok(None),
        }
    }
    if why.is_empty() {
        return Ok(None);
    }
    Ok(Some((why.join(", "), line)))
}

fn placement(rule: &Rule, g: &Graph, m: &Matcher, must_be_in: &[String]) -> Result<Vec<Finding>> {
    let sels: Vec<Selector> = must_be_in
        .iter()
        .map(|s| Selector::parse(s, &g.elements))
        .collect::<Result<_>>()?;
    let mut matched = Vec::new();
    for i in 0..g.files.len() {
        if let Some((why, line)) = matches(m, g, i)? {
            matched.push((i, why, line));
        }
    }
    let inside = matched
        .iter()
        .filter(|(i, _, _)| sels.iter().any(|s| s.matches_source(g.path(*i))))
        .count();
    let mut out = Vec::new();
    for (i, why, line) in &matched {
        let p = g.path(*i);
        if sels.iter().any(|s| s.matches_source(p)) {
            continue;
        }
        let targets: Vec<String> = must_be_in
            .iter()
            .map(|s| match g.elements.index_of(s) {
                Some(e) => g.elements.defs[e].pattern.clone(),
                None => s.clone(),
            })
            .collect();
        let mut sg = Subgraph::default();
        let a = node_id(p);
        sg.bad_node(&a, &short(p));
        sg.group(&format!("{} (current)", parent_dir(p)), vec![a.clone()]);
        sg.node("target", &targets.join(" | "));
        sg.group(
            &format!("{} (expected)", must_be_in.join(", ")),
            vec!["target".into()],
        );
        sg.edge(&a, "target", Some("✖ belongs in".into()), true);
        out.push(
            Finding::new(
                &rule.id,
                "placement",
                rule.severity,
                p,
                *line,
                1,
                format!("{why}, so it belongs in {}", must_be_in.join(" or ")),
                &[],
            )
            .fix_s(if targets.len() > 3 {
                format!(
                    "Move it under {} (or {} other places in the rule).",
                    targets[..3].join(", "),
                    targets.len() - 3
                )
            } else {
                format!("Move it under {}.", targets.join(" or "))
            })
            .evidence(format!(
                "{inside} of {} matching files already live there",
                matched.len()
            ))
            .graph(sg),
        );
    }
    Ok(out)
}

fn folders(
    rule: &Rule,
    g: &Graph,
    scope: &str,
    max_files: Option<usize>,
    banned: &[String],
) -> Result<Vec<Finding>> {
    let gm = crate::scan::glob(scope)?;
    let mut by_dir: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for f in &g.files {
        by_dir.entry(parent_dir(&f.path)).or_default().push(&f.path);
    }
    let banned: HashSet<String> = banned.iter().map(|s| s.to_lowercase()).collect();
    let folder_graph = |dir: &str, files: &[&str]| -> Subgraph {
        let mut sg = Subgraph::default();
        let mut members = Vec::new();
        for f in files.iter().take(8) {
            sg.node(&node_id(f), crate::graph::file_name(f));
            members.push(node_id(f));
        }
        if files.len() > 8 {
            sg.node("more", &format!("+{} more", files.len() - 8));
            members.push("more".into());
        }
        sg.group(
            &format!("{dir}/ ({})", crate::report::plural(files.len(), "file")),
            members,
        );
        sg
    };
    let mut out = Vec::new();
    for (dir, files) in &by_dir {
        if !(gm.is_match(dir) || gm.is_match(format!("{dir}/x"))) {
            continue;
        }
        if let Some(max) = max_files
            && files.len() > max
        {
            out.push(
                Finding::new(
                    &rule.id,
                    "folders",
                    rule.severity,
                    dir,
                    0,
                    0,
                    format!("{} source files in one folder (max {max})", files.len()),
                    &["max-files"],
                )
                .fix_s("Group related files into subfolders named after what they do.")
                .why_s("Large flat folders hide which files belong together.")
                .related(files.iter().map(|s| s.to_string()).collect())
                .graph(folder_graph(dir, files)),
            );
        }
        let name = crate::graph::file_name(dir).to_lowercase();
        if banned.contains(&name) {
            out.push(
                Finding::new(&rule.id, "folders", rule.severity, dir, 0, 0, format!("folder name `{name}` says nothing about what it holds"), &["banned-name"])
                    .fix_s("Move each file next to the code that uses it, or name the folder after its domain.")
                    .related(files.iter().map(|s| s.to_string()).collect())
                    .graph(folder_graph(dir, files)),
            );
        }
    }
    Ok(out)
}

fn element_limits(g: &Graph) -> Vec<Finding> {
    let mut out = Vec::new();
    let mut folder_counts: FxHashMap<(usize, &str), Vec<&str>> = FxHashMap::default();
    for (i, f) in g.files.iter().enumerate() {
        let Some(m) = &g.file_elem[i] else { continue };
        let def = &g.elements.defs[m.elem];
        let Some(lim) = &def.limits else { continue };
        let rid = format!("{}.limits", def.name);
        let p = f.path.as_str();
        let exported: Vec<&str> = f
            .components
            .iter()
            .filter(|c| c.exported)
            .map(|c| c.name.as_str())
            .collect();
        let push = |out: &mut Vec<Finding>, what: &str, msg: String, fix: String| {
            out.push(
                Finding::new(
                    &format!("{rid}.{what}"),
                    "limits",
                    crate::config::Severity::Error,
                    p,
                    1,
                    1,
                    msg,
                    &[],
                )
                .evidence(format!(
                    "limit set on element `{}` ({})",
                    def.name, def.pattern
                ))
                .fix_s(fix),
            );
        };
        if let Some(max) = lim.exported_components
            && exported.len() > max
        {
            let extra: Vec<&str> = exported.iter().skip(max).copied().collect();
            push(
                &mut out,
                "exportedComponents",
                format!(
                    "exports {} components ({}); limit for `{}` is {max}",
                    exported.len(),
                    exported.join(", "),
                    def.name
                ),
                format!("Move {} to their own files.", extra.join(", ")),
            );
        }
        if let Some(max) = lim.components
            && f.components.len() > max
        {
            let names: Vec<&str> = f.components.iter().map(|c| c.name.as_str()).collect();
            push(
                &mut out,
                "components",
                format!(
                    "defines {} components ({}); limit for `{}` is {max}",
                    names.len(),
                    names.join(", "),
                    def.name
                ),
                "Split the file so each component has a clear home.".into(),
            );
        }
        if let Some(max) = lim.exports {
            let n = f.exports.iter().filter(|e| !e.is_type).count();
            if n > max {
                push(
                    &mut out,
                    "exports",
                    format!("{n} exports; limit for `{}` is {max}", def.name),
                    "Split the file by responsibility.".into(),
                );
            }
        }
        if let Some(max) = lim.lines
            && f.lines > max
        {
            push(
                &mut out,
                "lines",
                format!("{} lines; limit for `{}` is {max}", f.lines, def.name),
                "Split the file by responsibility.".into(),
            );
        }
        if lim.file_name_matches_export == Some(true) {
            let stem = file_stem(p);
            let names: Vec<&str> = f
                .exports
                .iter()
                .filter(|e| !e.is_type && e.name != "default")
                .map(|e| e.name.as_str())
                .collect();
            let has_default = f.exports.iter().any(|e| e.name == "default");
            let norm = |s: &str| {
                s.chars()
                    .filter(|c| c.is_alphanumeric())
                    .collect::<String>()
                    .to_lowercase()
            };
            if stem != "index"
                && !names.is_empty()
                && !names.iter().any(|n| norm(n) == norm(stem))
                && !has_default
            {
                push(
                    &mut out,
                    "fileName",
                    format!(
                        "file name `{stem}` does not match any export ({})",
                        names.join(", ")
                    ),
                    format!("Rename the file to `{}` or rename the export.", names[0]),
                );
            }
        }
        if lim.files_per_folder.is_some() {
            folder_counts
                .entry((m.elem, parent_dir(p)))
                .or_default()
                .push(p);
        }
    }
    for ((ei, dir), files) in folder_counts {
        let def = &g.elements.defs[ei];
        let max = def
            .limits
            .as_ref()
            .and_then(|l| l.files_per_folder)
            .unwrap();
        if files.len() > max {
            out.push(
                Finding::new(
                    &format!("{}.limits.filesPerFolder", def.name),
                    "limits",
                    Severity::Error,
                    dir,
                    0,
                    0,
                    format!(
                        "{} files in one folder; limit for `{}` is {max}",
                        files.len(),
                        def.name
                    ),
                    &[],
                )
                .fix_s("Group related files into subfolders.")
                .related(files.iter().map(|s| s.to_string()).collect()),
            );
        }
    }
    out
}
