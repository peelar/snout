//! Inferred rules: conventions learned from the graph itself, reported as odd ones out.

use std::collections::{BTreeMap, BTreeSet};

use rustc_hash::{FxHashMap, FxHashSet};

use crate::baseline::Baseline;
use crate::config::{Config, Severity};
use crate::finding::{Finding, Subgraph};
use crate::graph::{Graph, file_stem};
use crate::rules::short;

/// `edge_base`: the element dependencies and look-alikes to compare against. In `--diff` mode
/// this is the base revision's graph; otherwise the baseline.
pub fn run(cfg: &Config, g: &Graph, edge_base: Option<&Baseline>) -> Vec<Finding> {
    let mut out = Vec::new();
    let inf = &cfg.infer;
    if inf.new_element_edge != Severity::Off
        && let Some(b) = edge_base
    {
        out.extend(new_element_edges(g, b, inf.new_element_edge, cfg));
    }
    if inf.undeclared_dependency != Severity::Off {
        out.extend(undeclared(g, inf.undeclared_dependency));
    }
    if inf.duplicate_code != Severity::Off {
        out.extend(duplicate_exports(
            g,
            inf.duplicate_code,
            edge_base.map(|b| &b.look_alikes),
        ));
        out.extend(copies_of_shared_code(g, inf.duplicate_code));
    }
    out
}

/// Entry points (routes, pages, scripts) import code but nothing imports them; they consume
/// conventions rather than define them.
fn is_entry(g: &Graph, i: usize) -> bool {
    const FRAMEWORK: &[&str] = &[
        "_app",
        "_document",
        "page",
        "layout",
        "route",
        "middleware",
        "instrumentation",
    ];
    FRAMEWORK.contains(&file_stem(g.path(i))) || g.importers(i, false).next().is_none()
}

fn nid(s: &str) -> String {
    format!("n{:x}", xxhash_rust::xxh3::xxh3_64(s.as_bytes()) & 0xffffff)
}

fn new_element_edges(g: &Graph, b: &Baseline, sev: Severity, cfg: &Config) -> Vec<Finding> {
    // Instances the baseline knew; new instances (a module added today) are expected to get new edges.
    let known: FxHashSet<String> = if b.instances.is_empty() {
        b.element_edges
            .iter()
            .flat_map(|e| e.split(" -> ").map(String::from).collect::<Vec<_>>())
            .collect()
    } else {
        b.instances.iter().cloned().collect()
    };
    // (edge) -> [(file, target, line, col)]
    let mut groups: BTreeMap<(String, String), Vec<(usize, usize, u32, u32)>> = BTreeMap::new();
    for i in 0..g.files.len() {
        let Some(a) = g.instance_label(i) else {
            continue;
        };
        if !known.contains(&a) {
            continue;
        }
        for (t, e) in g.deps(i, false) {
            let Some(bl) = g.instance_label(t) else {
                continue;
            };
            if a == bl || !known.contains(&bl) || b.element_edges.contains(&format!("{a} -> {bl}"))
            {
                continue;
            }
            // Only peers: module -> module, app -> app. Edges across kinds (module -> package) follow
            // the direction the declared rules already govern.
            if g.file_elem[i].as_ref().map(|m| m.elem) != g.file_elem[t].as_ref().map(|m| m.elem) {
                continue;
            }
            if explicitly_allowed(cfg, g, i, t) {
                continue;
            }
            groups
                .entry((a.clone(), bl))
                .or_default()
                .push((i, t, e.line, e.col));
        }
    }
    // Peer graph of the head revision, to tell plain new coupling from coupling that closes a cycle.
    let mut peer: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for i in 0..g.files.len() {
        let Some(mi) = g.file_elem[i].as_ref() else {
            continue;
        };
        for (t, _) in g.deps(i, false) {
            let Some(mt) = g.file_elem[t].as_ref() else {
                continue;
            };
            if mi.elem == mt.elem && mi.captures != mt.captures {
                peer.entry(mi.instance_label(&g.elements))
                    .or_default()
                    .insert(mt.instance_label(&g.elements));
            }
        }
    }
    // Shortest path from `from` back to `to` in the peer graph.
    let path_back = |from: &str, to: &str| -> Option<Vec<String>> {
        let mut prev: BTreeMap<String, String> = BTreeMap::new();
        let mut q = std::collections::VecDeque::from([from.to_string()]);
        let mut seen: BTreeSet<String> = [from.to_string()].into();
        while let Some(n) = q.pop_front() {
            if n == to {
                let mut p = vec![n.clone()];
                let mut c = n;
                while let Some(x) = prev.get(&c) {
                    p.push(x.clone());
                    c = x.clone();
                }
                p.reverse();
                return Some(p);
            }
            for m in peer.get(&n).into_iter().flatten() {
                if seen.insert(m.clone()) {
                    prev.insert(m.clone(), n.clone());
                    q.push_back(m.clone());
                }
            }
        }
        None
    };
    let mut out = Vec::new();
    for ((a, bl), uses) in groups {
        let key = format!("{a} -> {bl}");
        // A new dependency that closes a cycle between peers is an error, not a judgment call.
        if let Some(back) = path_back(&bl, &a) {
            let (fi, ti, line, col) = uses[0];
            let mut chain = vec![a.clone()];
            chain.extend(back.iter().cloned());
            // The same two-way shape already exists with one of these modules (e.g. a tRPC app router
            // that every module router registers in): an established pattern, so a warning.
            let kind = |l: &str| l.split(':').next().unwrap_or("").to_string();
            let two_way_in_base = |x: &str| {
                b.element_edges
                    .iter()
                    .filter_map(|e| e.split_once(" -> "))
                    .find(|(p, q)| {
                        (*p == x || *q == x)
                            && kind(p) == kind(&a)
                            && kind(q) == kind(&a)
                            && b.element_edges.contains(&format!("{q} -> {p}"))
                    })
            };
            if chain.len() == 3
                && let Some((p, q)) = two_way_in_base(&a).or_else(|| two_way_in_base(&bl))
            {
                out.push(
                        Finding::new("infer/new-element-edge", "infer", sev, g.path(fi), line, col,
                            format!("new dependency `{a}` → `{bl}` makes them depend on each other, like `{p}` ⇄ `{q}` already do"), &[&key])
                            .why_s("Two-way module dependencies are cycles; this one follows a pattern the code already has.")
                            .fix_s("Fine if this is the established registration pattern; otherwise move the shared piece into a module both can import.")
                            .evidence(format!("`{p}` ⇄ `{q}` exists at the base revision"))
                            .related(vec![g.path(ti).to_string()]),
                    );
                continue;
            }
            let mut sg = Subgraph::default();
            for w in chain.windows(2) {
                sg.node(&nid(&w[0]), &w[0]).node(&nid(&w[1]), &w[1]);
                let is_new = w[0] == a && w[1] == bl;
                sg.edge(
                    &nid(&w[0]),
                    &nid(&w[1]),
                    Some(if is_new {
                        format!("new: {}", short(g.path(fi)))
                    } else {
                        "existing".into()
                    }),
                    is_new,
                );
            }
            out.push(
                Finding::new("infer/new-element-edge", "cycles", Severity::Error, g.path(fi), line, col,
                    format!("new dependency `{a}` → `{bl}` closes a cycle: {}", chain.join(" → ")), &[&key])
                    .why_s("Modules that depend on each other can no longer be understood, tested or moved separately.")
                    .fix_s(format!("Move what `{a}` needs from `{bl}` (or the reverse) into a module both can import, or invert the dependency."))
                    .related(vec![g.path(ti).to_string()])
                    .graph(sg),
            );
            continue;
        }
        let (fi, ti, line, col) = uses[0];
        let files: BTreeSet<&str> = uses.iter().map(|u| g.path(u.0)).collect();
        let mut sg = Subgraph::default();
        sg.node("A", &a).node("B", &bl);
        sg.edge(
            "A",
            "B",
            Some(format!(
                "new: {} → {}",
                short(g.path(fi)),
                short(g.path(ti))
            )),
            true,
        );
        let more = if files.len() > 1 {
            format!(" and {} more files", files.len() - 1)
        } else {
            String::new()
        };
        out.push(
            Finding::new("infer/new-element-edge", "infer", sev, g.path(fi), line, col,
                format!("new dependency `{a}` → `{bl}` (via `{}`){more}", g.path(ti)), &[&key])
                .why_s("Two peers that did not depend on each other now do; peer coupling is how modules stop being separable.")
                .fix_s("Check that the dependency is wanted. If not, depend on a shared element instead. If it is, allow it in an `imports` rule, or add `// snout-ignore infer/new-element-edge: <reason>` on the import.")
                .evidence(format!("{} known element dependencies; this one is new", b.element_edges.len()))
                .related(files.iter().map(|s| s.to_string()).chain(std::iter::once(g.path(ti).to_string())).collect())
                .graph(sg),
        );
    }
    out
}

/// An `imports` rule whose `from` covers the importer and whose `allow` names the target.
fn explicitly_allowed(cfg: &Config, g: &Graph, i: usize, t: usize) -> bool {
    cfg.rules.iter().any(|r| match &r.kind {
        crate::config::RuleKind::Imports {
            from,
            allow: Some(allow),
            ..
        } => {
            let Ok(fs) = crate::elements::Selector::parse(from, &g.elements) else {
                return false;
            };
            fs.matches_source(g.path(i))
                && allow.iter().any(|a| {
                    crate::elements::Selector::parse(a, &g.elements).is_ok_and(|s| {
                        s.matches_file(
                            g.path(t),
                            g.path(i),
                            g.file_elem[t].as_ref(),
                            g.file_elem[i].as_ref(),
                        )
                    })
                })
        }
        _ => false,
    })
}

/// Imports of packages that the importer's package.json does not declare.
/// Whether `name` can be a package on npm. Bundler and framework specifiers
/// (`virtual:pwa-register`, `$app`, `#imports`, `~icons`) cannot, and are not dependencies.
fn is_npm_name(name: &str) -> bool {
    let ok = |part: &str| {
        part.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '-')
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-._~".contains(c))
    };
    match name.strip_prefix('@') {
        Some(scoped) => scoped
            .split_once('/')
            .is_some_and(|(scope, pkg)| ok(scope) && ok(pkg)),
        None => ok(name),
    }
}

fn undeclared(g: &Graph, sev: Severity) -> Vec<Finding> {
    use crate::graph::Target;
    let root_pkg = g.packages.iter().position(|p| p.dir.is_empty());
    let mut out = Vec::new();
    let mut seen = FxHashSet::default();
    for e in &g.edges {
        if e.is_type || !e.resolved {
            continue;
        }
        let Some(pi) = g.file_pkg[e.from] else {
            continue;
        };
        let pkg = &g.packages[pi];
        let name = match &e.target {
            Target::File(t) => match g.file_pkg[*t] {
                Some(tp)
                    if tp != pi
                        && !g.packages[tp].dir.is_empty()
                        && crate::graph::package_name(&e.specifier) == g.packages[tp].name =>
                {
                    g.packages[tp].name.clone()
                }
                _ => continue,
            },
            Target::External(n) if is_npm_name(n) => n.clone(),
            _ => continue,
        };
        if name == pkg.name
            || pkg.deps.contains(&name)
            || pkg.deps.contains(&format!("@types/{name}"))
        {
            continue;
        }
        // In a monorepo, root-level tooling may rely on the root package.json.
        if root_pkg == Some(pi) && g.packages.len() > 1 {
            continue;
        }
        let file = g.path(e.from);
        if !seen.insert((file.to_string(), name.clone())) {
            continue;
        }
        let pj = if pkg.dir.is_empty() {
            "package.json".to_string()
        } else {
            format!("{}/package.json", pkg.dir)
        };
        out.push(
            Finding::new("infer/undeclared-dependency", "infer", sev, file, e.line, e.col,
                format!("imports `{name}`, which `{pj}` does not declare"), &[&name])
                .why_s("An undeclared dependency works only by accident (hoisting or workspace links) and breaks when installs change.")
                .fix_s(format!("Add `{name}` to `{pj}`, or import what you need from a declared dependency."))
                .evidence(format!("`{}` declares {} dependencies; `{name}` is not among them", pkg.name, pkg.deps.len())),
        );
    }
    out
}

fn jaccard(a: &[u32], b: &[u32]) -> f64 {
    let (mut i, mut j, mut inter) = (0, 0, 0usize);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                inter += 1;
                i += 1;
                j += 1;
            }
        }
    }
    let union = a.len() + b.len() - inter;
    if union == 0 {
        0.0
    } else {
        inter as f64 / union as f64
    }
}

/// A function or class copied from a shared package (one other packages import) into another
/// package, instead of being imported from it.
fn copies_of_shared_code(g: &Graph, sev: Severity) -> Vec<Finding> {
    use crate::graph::Target;
    // Shared packages: imported from another package that declares them as a dependency.
    // An undeclared import (say, one app reaching into another) does not make a package shared.
    let mut shared: FxHashSet<usize> = FxHashSet::default();
    for e in &g.edges {
        if let Target::File(t) = e.target
            && let (Some(a), Some(b)) = (g.file_pkg[e.from], g.file_pkg[t])
            && a != b
            && g.packages[a].deps.contains(&g.packages[b].name)
        {
            shared.insert(b);
        }
    }
    const K: usize = 12;
    let mut index: FxHashMap<u32, Vec<(usize, usize)>> = FxHashMap::default();
    for (fi, f) in g.files.iter().enumerate() {
        if f.generated || !g.file_pkg[fi].is_some_and(|p| shared.contains(&p)) {
            continue;
        }
        if !f.exports.iter().any(|_| true) {
            continue;
        }
        for (di, d) in f.decls.iter().enumerate() {
            // Only what the package exports can be imported instead.
            if !f.exports.iter().any(|e| e.name == d.name) {
                continue;
            }
            for &h in d.norm_shingles.iter().take(K) {
                index.entry(h).or_default().push((fi, di));
            }
        }
    }
    let mut out = Vec::new();
    for (fi, f) in g.files.iter().enumerate() {
        if f.generated {
            continue;
        }
        for d in &f.decls {
            let mut votes: FxHashMap<(usize, usize), usize> = FxHashMap::default();
            for &h in d.norm_shingles.iter().take(K) {
                for &c in index.get(&h).into_iter().flatten() {
                    if g.file_pkg[c.0] != g.file_pkg[fi] {
                        *votes.entry(c).or_default() += 1;
                    }
                }
            }
            let best = votes
                .into_iter()
                .filter(|(_, n)| *n >= 3)
                .map(|((sf, sd), _)| {
                    let o = &g.files[sf].decls[sd];
                    (
                        (sf, sd),
                        jaccard(&d.shingles, &o.shingles),
                        jaccard(&d.norm_shingles, &o.norm_shingles),
                    )
                })
                .filter(|(_, j, nj)| *j >= 0.8 || (*nj >= 0.92 && d.tokens >= 60))
                .max_by(|a, b| a.1.max(a.2).partial_cmp(&b.1.max(b.2)).unwrap());
            let Some(((sf, sd), j, nj)) = best else {
                continue;
            };
            let orig = &g.files[sf].decls[sd];
            let pkg = g.package_of(sf).map(|p| p.name.clone()).unwrap_or_default();
            let mut sg = Subgraph::default();
            let (x, y) = (nid(g.path(fi)), nid(g.path(sf)));
            sg.bad_node(&x, &format!("{} · {}", short(g.path(fi)), d.name))
                .node(&y, &format!("{} · {}", pkg, orig.name));
            sg.edge(
                &x,
                &y,
                Some(format!("✖ {:.0}% similar", j.max(nj) * 100.0)),
                true,
            );
            out.push(
                Finding::new("infer/duplicate-code", "infer", sev, g.path(fi), d.line, 1,
                    format!("`{}` is a near copy of `{}` exported by `{pkg}`", d.name, orig.name), &[])
                    .why_s("Copying a shared package's code into an app forks it: fixes in the package no longer reach the copy.")
                    .fix_s(format!("Import `{}` from `{pkg}` instead.", orig.name))
                    .evidence(format!("{:.0}% of 4-token sequences match, ignoring names ({} and {} tokens)", j.max(nj) * 100.0, d.tokens, orig.tokens))
                    .related(vec![g.path(sf).to_string()])
                    .graph(sg)
                    .stable_key(&["infer/duplicate-code/shared", g.package_of(fi).map(|p| p.name.as_str()).unwrap_or(""), &d.name, &pkg, &orig.name]),
            );
        }
    }
    out
}

type DeclId = (usize, usize);

/// What identifies a declaration wherever its file moves: its name and a hash of its body.
fn decl_key(d: &crate::scan::DeclFact) -> String {
    format!("{}:{}", d.name, d.shingles.first().copied().unwrap_or(0))
}

/// Declarations by key, each with the files that held one.
pub type Known = BTreeMap<String, Vec<String>>;

/// Every declaration: what existed at the base revision.
pub fn all_decls(g: &Graph) -> Known {
    let mut out = Known::new();
    for f in g.files.iter().filter(|f| !f.generated) {
        for d in &f.decls {
            out.entry(decl_key(d)).or_default().push(f.path.clone());
        }
    }
    out
}

/// Declarations that have a look-alike: what the baseline remembers.
pub fn look_alikes(g: &Graph) -> Known {
    let members: BTreeSet<DeclId> = look_alike_pairs(g)
        .into_iter()
        .flat_map(|(a, b, _)| [a, b])
        .collect();
    let mut out = Known::new();
    for (f, d) in members {
        out.entry(decl_key(&g.files[f].decls[d]))
            .or_default()
            .push(g.path(f).to_string());
    }
    out
}

/// Pairs of near-duplicate top-level functions and classes inside one package, with their similarity.
fn look_alike_pairs(g: &Graph) -> Vec<(DeclId, DeclId, f64)> {
    const K: usize = 12;
    // Candidate pairs: declarations sharing at least 3 of their K smallest shingles (bottom-k sketch).
    let mut index: FxHashMap<(Option<usize>, u32), Vec<DeclId>> = FxHashMap::default();
    for (fi, f) in g.files.iter().enumerate() {
        if f.generated {
            continue;
        }
        for (di, d) in f.decls.iter().enumerate() {
            for &h in d.norm_shingles.iter().take(K) {
                index.entry((g.file_pkg[fi], h)).or_default().push((fi, di));
            }
        }
    }
    let mut shared: FxHashMap<(DeclId, DeclId), usize> = FxHashMap::default();
    for list in index.values() {
        if list.len() > 50 {
            continue; // boilerplate shingle
        }
        for x in 0..list.len() {
            for y in x + 1..list.len() {
                let (a, b) = (list[x], list[y]);
                if a.0 == b.0 {
                    continue;
                }
                let key = if a < b { (a, b) } else { (b, a) };
                *shared.entry(key).or_default() += 1;
            }
        }
    }
    let mut pairs: Vec<_> = shared
        .into_iter()
        .filter(|(_, n)| *n >= 3)
        .map(|(k, _)| k)
        .collect();
    pairs.sort();
    let mut passing = Vec::new();
    for ((fa, da), (fb, db)) in pairs {
        if is_entry(g, fa) && is_entry(g, fb) {
            continue; // route handlers and pages follow templates on purpose
        }
        let (a, b) = (&g.files[fa].decls[da], &g.files[fb].decls[db]);
        let j = jaccard(&a.shingles, &b.shingles);
        let nj = jaccard(&a.norm_shingles, &b.norm_shingles);
        let same_name = a.name == b.name;
        let renamed_copy = nj >= 0.92 && a.tokens.min(b.tokens) >= 60;
        if j < 0.8 && !(same_name && j >= 0.6) && !renamed_copy {
            continue;
        }
        passing.push(((fa, da), (fb, db), j.max(nj)));
    }
    passing
}

/// Groups of mutual look-alikes: each member mapped to its group's members.
fn families(passing: &[(DeclId, DeclId, f64)]) -> FxHashMap<DeclId, std::rc::Rc<Vec<DeclId>>> {
    let mut parent: FxHashMap<DeclId, DeclId> = FxHashMap::default();
    fn find(p: &FxHashMap<DeclId, DeclId>, x: DeclId) -> DeclId {
        let mut r = x;
        while let Some(&n) = p.get(&r) {
            if n == r {
                break;
            }
            r = n;
        }
        r
    }
    for (a, b, _) in passing {
        let (ra, rb) = (find(&parent, *a), find(&parent, *b));
        parent.entry(ra).or_insert(ra);
        parent.entry(rb).or_insert(rb);
        if ra != rb {
            parent.insert(ra, rb);
        }
    }
    let mut groups: BTreeMap<DeclId, Vec<DeclId>> = BTreeMap::new();
    let members: BTreeSet<DeclId> = passing.iter().flat_map(|(a, b, _)| [*a, *b]).collect();
    for m in members {
        groups.entry(find(&parent, m)).or_default().push(m);
    }
    let mut out = FxHashMap::default();
    for group in groups.into_values() {
        let group = std::rc::Rc::new(group);
        for m in group.iter() {
            out.insert(*m, group.clone());
        }
    }
    out
}

/// Near-duplicate top-level functions and classes inside one package (a re-implemented helper).
///
/// Three or more mutual copies are a template family (one per webhook, one per provider), not a
/// stray copy, unless `known` shows the family just grew out of one or two declarations: then
/// the members that were not there before are copies.
fn duplicate_exports(g: &Graph, sev: Severity, known: Option<&Known>) -> Vec<Finding> {
    let passing = look_alike_pairs(g);
    let family_of = families(&passing);
    let uses = |f: usize| g.importers(f, false).count();
    // The likelier original first: the file more files import (a new file has none), then the earlier path.
    let seniority = |m: &DeclId| (std::cmp::Reverse(uses(m.0)), g.path(m.0).to_string(), m.1);

    // Members that joined a family which had one or two members before.
    let mut joined: FxHashSet<DeclId> = FxHashSet::default();
    let mut grown: FxHashSet<DeclId> = FxHashSet::default();
    let mut seen_family: FxHashSet<*const Vec<DeclId>> = FxHashSet::default();
    for family in family_of.values() {
        if family.len() <= 2 || !seen_family.insert(std::rc::Rc::as_ptr(family)) {
            continue;
        }
        let Some(known) = known else {
            continue;
        };
        // A member was there before if a declaration with its key was: the one in the same
        // file if there is one, else (the file moved) the most senior.
        let mut members: Vec<DeclId> = family.to_vec();
        members.sort_by_key(|m| {
            let was_here = known
                .get(&decl_key(&g.files[m.0].decls[m.1]))
                .is_some_and(|paths| paths.iter().any(|p| p == g.path(m.0)));
            (!was_here, seniority(m))
        });
        let mut left: BTreeMap<String, usize> = BTreeMap::new();
        let mut new_members = Vec::new();
        for m in &members {
            let key = decl_key(&g.files[m.0].decls[m.1]);
            let quota = left
                .entry(key.clone())
                .or_insert_with(|| known.get(&key).map_or(0, |paths| paths.len()));
            if *quota > 0 {
                *quota -= 1;
            } else {
                new_members.push(*m);
            }
        }
        let before = members.len() - new_members.len();
        if (1..=2).contains(&before) {
            grown.extend(members.iter().copied());
            joined.extend(new_members);
        }
    }
    // One finding per joiner: against the most senior look-alike that was already there.
    let mut partner: FxHashMap<DeclId, DeclId> = FxHashMap::default();
    for (a, b, _) in &passing {
        for (me, other) in [(a, b), (b, a)] {
            if !joined.contains(me) {
                continue;
            }
            let rank = |m: &DeclId| (joined.contains(m), seniority(m));
            if partner.get(me).is_none_or(|cur| rank(other) < rank(cur)) {
                partner.insert(*me, *other);
            }
        }
    }

    let mut out = Vec::new();
    for ((fa, da), (fb, db), j) in passing {
        let (ia, ib) = ((fa, da), (fb, db));
        let family_size = family_of.get(&ia).map_or(2, |f| f.len());
        let a_joined = joined.contains(&ia) && partner.get(&ia) == Some(&ib);
        let b_joined = joined.contains(&ib) && partner.get(&ib) == Some(&ia);
        if family_size > 2 {
            let both_were_there =
                grown.contains(&ia) && !joined.contains(&ia) && !joined.contains(&ib);
            if !(a_joined || b_joined || both_were_there) {
                continue;
            }
        }
        let (a, b) = (&g.files[fa].decls[da], &g.files[fb].decls[db]);
        let same_name = a.name == b.name;
        // Report on the copy: the one that just joined, else the less senior of the two.
        let a_is_original = if a_joined != b_joined {
            b_joined
        } else {
            seniority(&ia) <= seniority(&ib)
        };
        let (keep, dup) = if a_is_original {
            ((fa, a), (fb, b))
        } else {
            ((fb, b), (fa, a))
        };
        let mut sg = Subgraph::default();
        let x = nid(g.path(dup.0));
        let y = nid(g.path(keep.0));
        sg.bad_node(&x, &format!("{} · {}", short(g.path(dup.0)), dup.1.name))
            .node(&y, &format!("{} · {}", short(g.path(keep.0)), keep.1.name));
        sg.edge(&x, &y, Some(format!("✖ {:.0}% similar", j * 100.0)), true);
        let what = if same_name {
            format!("`{}`", dup.1.name)
        } else {
            format!("`{}` (named `{}` there)", dup.1.name, keep.1.name)
        };
        let mut evidence = format!(
            "{:.0}% of 4-token sequences match, ignoring names ({} and {} tokens)",
            j * 100.0,
            dup.1.tokens,
            keep.1.tokens
        );
        if a_joined || b_joined {
            evidence.push_str(&format!(
                "; {} look-alikes now, and this one is new",
                family_size
            ));
        }
        out.push(
            Finding::new("infer/duplicate-code", "infer", sev, g.path(dup.0), dup.1.line, 1,
                format!("{what} is a near copy of the one in `{}`", g.path(keep.0)), &[&dup.1.name, g.path(keep.0), &keep.1.name])
                .why_s("Agents often re-implement a helper that already exists instead of importing it.")
                .fix_s(if g.importers(dup.0, false).next().is_some() && g.importers(keep.0, false).next().is_some() && dup.1.name != keep.1.name {
                    // Both copies already have callers: a twin, not a fresh copy.
                    format!("Both copies are in use. Extract the shared part of `{}` and `{}` into one module both import, or record why they must differ.", dup.1.name, keep.1.name)
                } else if g.files[keep.0].exports.iter().any(|e| e.name == keep.1.name) {
                    format!("Import and reuse `{}` from `{}:{}`, or extract a shared version.", keep.1.name, g.path(keep.0), keep.1.line)
                } else {
                    format!("`{}` in `{}:{}` is not exported: move it to a shared module and import it from both places.", keep.1.name, g.path(keep.0), keep.1.line)
                })
                .evidence(evidence)
                .related(vec![g.path(keep.0).to_string()])
                .graph(sg)
                .stable_key(&{
                    // Same key whichever copy is reported, and whatever the files are called.
                    let mut sides = [decl_key(dup.1), decl_key(keep.1)];
                    sides.sort();
                    let mut key = vec!["infer/duplicate-code".to_string(), sides[0].clone(), sides[1].clone()];
                    // A copy that joins identical twins must not hide behind their accepted finding.
                    if a_joined || b_joined {
                        key.push(format!("look-alike {family_size}"));
                    }
                    key
                }.iter().map(|s| s.as_str()).collect::<Vec<_>>()),
        );
    }
    out
}
