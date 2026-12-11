//! Module resolution and the file import graph.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use oxc_resolver::{ResolveOptions, Resolver, TsconfigDiscovery};
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use serde::Serialize;

use crate::elements::{ElementMatch, Elements};
use crate::scan::{FileFacts, to_slash};

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, serde::Deserialize)]
pub enum Target {
    File(usize),
    /// External package name (`react`, `@acme/sdk`, `node:fs`).
    External(String),
    /// Resolved inside the repo but not analyzed (tests, generated, excluded, non-JS assets).
    Unscanned(String),
    Unresolved,
}

#[derive(Debug, Clone, Serialize)]
pub struct Edge {
    pub from: usize,
    pub target: Target,
    pub specifier: String,
    pub line: u32,
    pub col: u32,
    pub is_type: bool,
    pub is_dynamic: bool,
    pub is_reexport: bool,
    pub names: Vec<String>,
    /// False when the target is a guess (a bare specifier nothing resolved, e.g. a missing alias).
    pub resolved: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Package {
    pub name: String,
    /// Declared dependencies (all dependency fields of package.json).
    #[serde(skip)]
    pub deps: std::collections::BTreeSet<String>,
    /// Directory relative to root ("" for the root package).
    pub dir: String,
}

#[derive(Debug, Default, Clone, Serialize)]
pub struct Stats {
    pub files: usize,
    pub parse_errors: usize,
    pub imports: usize,
    pub internal: usize,
    pub external: usize,
    pub unscanned: usize,
    pub unresolved: usize,
    pub unresolved_samples: Vec<String>,
    pub unscanned_by_ext: std::collections::BTreeMap<String, usize>,
    /// Files the parser could not read; rules skip their imports.
    pub parse_error_files: Vec<String>,
    /// Source files that resolved but are not analyzed (excluded or outside include).
    pub unscanned_source_samples: Vec<String>,
    pub workspace_edges: usize,
}

pub struct Graph {
    pub root: PathBuf,
    pub files: Vec<FileFacts>,
    pub index: FxHashMap<String, usize>,
    pub edges: Vec<Edge>,
    pub out: Vec<Vec<usize>>,
    pub inc: Vec<Vec<usize>>,
    pub packages: Vec<Package>,
    pub file_pkg: Vec<Option<usize>>,
    pub elements: Elements,
    pub file_elem: Vec<Option<ElementMatch>>,
    pub stats: Stats,
}

const NODE_BUILTINS: &[&str] = &[
    "assert",
    "async_hooks",
    "buffer",
    "child_process",
    "cluster",
    "console",
    "constants",
    "crypto",
    "dgram",
    "diagnostics_channel",
    "dns",
    "domain",
    "events",
    "fs",
    "http",
    "http2",
    "https",
    "inspector",
    "module",
    "net",
    "os",
    "path",
    "perf_hooks",
    "process",
    "punycode",
    "querystring",
    "readline",
    "repl",
    "stream",
    "string_decoder",
    "sys",
    "timers",
    "tls",
    "trace_events",
    "tty",
    "url",
    "util",
    "v8",
    "vm",
    "wasi",
    "worker_threads",
    "zlib",
    "test",
    "sqlite",
];

pub fn package_name(spec: &str) -> String {
    if let Some(rest) = spec.strip_prefix("node:") {
        return format!("node:{}", rest.split('/').next().unwrap_or(rest));
    }
    let mut parts = spec.split('/');
    let first = parts.next().unwrap_or(spec);
    if first.starts_with('@') {
        match parts.next() {
            Some(second) => format!("{first}/{second}"),
            None => first.to_string(),
        }
    } else if NODE_BUILTINS.contains(&first) {
        format!("node:{first}")
    } else {
        first.to_string()
    }
}

fn is_bare(spec: &str) -> bool {
    !(spec.starts_with('.') || spec.starts_with('/'))
}

fn make_resolver() -> Resolver {
    let exts = [
        ".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs", ".json", ".d.ts",
    ];
    Resolver::new(ResolveOptions {
        tsconfig: Some(TsconfigDiscovery::Auto),
        extensions: exts.iter().map(|s| s.to_string()).collect(),
        extension_alias: vec![
            (
                ".js".into(),
                vec![".ts".into(), ".tsx".into(), ".d.ts".into(), ".js".into()],
            ),
            (
                ".mjs".into(),
                vec![".mts".into(), ".d.mts".into(), ".mjs".into()],
            ),
            (
                ".cjs".into(),
                vec![".cts".into(), ".d.cts".into(), ".cjs".into()],
            ),
        ],
        condition_names: vec![
            "types".into(),
            "import".into(),
            "require".into(),
            "node".into(),
            "default".into(),
        ],
        main_fields: vec!["types".into(), "module".into(), "main".into()],
        symlinks: true,
        ..ResolveOptions::default()
    })
}

/// Find workspace packages: every package.json that owns at least one scanned file.
fn discover_packages(root: &Path, files: &[FileFacts]) -> (Vec<Package>, Vec<Option<usize>>) {
    let mut dir_pkg: FxHashMap<String, Option<usize>> = FxHashMap::default();
    let mut packages: Vec<Package> = Vec::new();
    let mut file_pkg = Vec::with_capacity(files.len());
    for f in files {
        let mut dir = parent_dir(&f.path).to_string();
        let mut visited: Vec<String> = Vec::new();
        let found = loop {
            if let Some(p) = dir_pkg.get(&dir) {
                break *p;
            }
            visited.push(dir.clone());
            let pj = root.join(&dir).join("package.json");
            if pj.is_file() {
                let v = std::fs::read_to_string(&pj)
                    .ok()
                    .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
                let name = v
                    .as_ref()
                    .and_then(|v| v.get("name").and_then(|n| n.as_str()).map(String::from))
                    .unwrap_or_else(|| {
                        if dir.is_empty() {
                            "<root>".into()
                        } else {
                            dir.clone()
                        }
                    });
                let mut deps = std::collections::BTreeSet::new();
                for field in [
                    "dependencies",
                    "devDependencies",
                    "peerDependencies",
                    "optionalDependencies",
                ] {
                    if let Some(o) = v
                        .as_ref()
                        .and_then(|v| v.get(field))
                        .and_then(|d| d.as_object())
                    {
                        deps.extend(o.keys().cloned());
                    }
                }
                packages.push(Package {
                    name,
                    dir: dir.clone(),
                    deps,
                });
                break Some(packages.len() - 1);
            }
            if dir.is_empty() {
                break None;
            }
            dir = parent_dir(&dir).to_string();
        };
        for d in visited {
            dir_pkg.insert(d, found);
        }
        file_pkg.push(found);
    }
    (packages, file_pkg)
}

pub fn parent_dir(p: &str) -> &str {
    match p.rfind('/') {
        Some(i) => &p[..i],
        None => "",
    }
}

pub fn file_name(p: &str) -> &str {
    match p.rfind('/') {
        Some(i) => &p[i + 1..],
        None => p,
    }
}

pub fn file_stem(p: &str) -> &str {
    let n = file_name(p);
    match n.find('.') {
        Some(i) => &n[..i],
        None => n,
    }
}

impl Graph {
    pub fn build(root: &Path, files: Vec<FileFacts>, elements: Elements) -> Graph {
        Self::build_with(root, files, elements, None)
    }

    /// Build the graph, reusing earlier resolutions for files where `reuse[i]` is set.
    pub fn build_with(
        root: &Path,
        files: Vec<FileFacts>,
        elements: Elements,
        reuse: Option<&[Option<Vec<(Target, bool)>>]>,
    ) -> Graph {
        let index: FxHashMap<String, usize> = files
            .iter()
            .enumerate()
            .map(|(i, f)| (f.path.clone(), i))
            .collect();
        let (packages, file_pkg) = discover_packages(root, &files);
        let ws_names: FxHashMap<String, usize> = packages
            .iter()
            .enumerate()
            .map(|(i, p)| (p.name.clone(), i))
            .collect();
        let resolver = make_resolver();
        // tsconfig `paths` keys: an unresolved specifier under one of these is a missing alias target
        // (e.g. not-yet-generated code), not an npm package.
        let mut aliases: Vec<String> = Vec::new();
        for pk in &packages {
            for name in ["tsconfig.json", "jsconfig.json"] {
                let t = std::fs::read_to_string(root.join(&pk.dir).join(name)).unwrap_or_default();
                let v: Option<serde_json::Value> =
                    jsonc_parser::parse_to_serde_value(&t, &Default::default())
                        .ok()
                        .flatten();
                if let Some(paths) = v
                    .as_ref()
                    .and_then(|v| v.pointer("/compilerOptions/paths"))
                    .and_then(|p| p.as_object())
                {
                    aliases.extend(
                        paths
                            .keys()
                            .map(|k| k.trim_end_matches('*').to_string())
                            .filter(|k| !k.is_empty()),
                    );
                }
            }
        }
        let aliases = &aliases;
        let canon_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let samples = Mutex::new(Vec::<String>::new());

        let per_file: Vec<Vec<Edge>> = files
            .par_iter()
            .enumerate()
            .map(|(fi, f)| {
                let abs = root.join(&f.path);
                let cached = reuse
                    .and_then(|r| r.get(fi))
                    .and_then(|c| c.as_ref())
                    .filter(|c| c.len() == f.imports.len());
                f.imports
                    .iter()
                    .enumerate()
                    .map(|(k, imp)| {
                        let (target, resolved) = if let Some(c) = cached {
                            c[k].clone()
                        } else {
                            resolve_one(
                                &resolver,
                                &abs,
                                &imp.specifier,
                                &canon_root,
                                &index,
                                &packages,
                                &ws_names,
                                aliases,
                            )
                        };
                        if target == Target::Unresolved {
                            let mut s = samples.lock().unwrap();
                            if s.len() < 20 {
                                s.push(format!("{}: {}", f.path, imp.specifier));
                            }
                        }
                        Edge {
                            from: fi,
                            target,
                            specifier: imp.specifier.clone(),
                            line: imp.line,
                            col: imp.col,
                            is_type: imp.is_type,
                            is_dynamic: imp.is_dynamic,
                            is_reexport: imp.is_reexport,
                            names: imp.names.clone(),
                            resolved,
                        }
                    })
                    .collect()
            })
            .collect();

        let mut edges = Vec::new();
        let mut out = vec![Vec::new(); files.len()];
        let mut inc = vec![Vec::new(); files.len()];
        let mut stats = Stats {
            files: files.len(),
            ..Default::default()
        };
        for es in per_file {
            for e in es {
                stats.imports += 1;
                let ei = edges.len();
                match &e.target {
                    Target::File(t) => {
                        stats.internal += 1;
                        inc[*t].push(ei);
                    }
                    Target::External(_) => stats.external += 1,
                    Target::Unscanned(p) => {
                        stats.unscanned += 1;
                        let key = if p.contains("/generated/") {
                            "generated".to_string()
                        } else if crate::scan::is_test_path(p) {
                            "test".to_string()
                        } else {
                            p.rsplit('.').next().unwrap_or("").to_string()
                        };
                        if (key == "ts" || key == "tsx" || key == "mts" || key == "js")
                            && stats.unscanned_source_samples.len() < 10
                            && !stats.unscanned_source_samples.contains(p)
                        {
                            stats.unscanned_source_samples.push(p.clone());
                        }
                        *stats.unscanned_by_ext.entry(key).or_default() += 1;
                    }
                    Target::Unresolved => stats.unresolved += 1,
                }
                out[e.from].push(ei);
                edges.push(e);
            }
        }
        stats.parse_errors = files.iter().filter(|f| f.parse_error).count();
        stats.parse_error_files = files
            .iter()
            .filter(|f| f.parse_error)
            .map(|f| f.path.clone())
            .collect();
        stats.workspace_edges = edges
            .iter()
            .filter(|e| matches!(e.target, Target::File(t) if file_pkg[t] != file_pkg[e.from]))
            .count();
        stats.unresolved_samples = samples.into_inner().unwrap();
        let file_elem = files.iter().map(|f| elements.match_path(&f.path)).collect();
        Graph {
            root: root.to_path_buf(),
            files,
            index,
            edges,
            out,
            inc,
            packages,
            file_pkg,
            elements,
            file_elem,
            stats,
        }
    }

    /// A graph from explicit edges, for rule tests: (file, imports) where an import is a path or `npm:pkg`.
    pub fn synthetic(spec: &[(String, Vec<String>)], elements: Elements) -> Graph {
        let mut paths: Vec<String> = Vec::new();
        for (f, imps) in spec {
            if !paths.contains(f) {
                paths.push(f.clone());
            }
            for t in imps {
                if !t.starts_with("npm:") && !paths.contains(t) {
                    paths.push(t.clone());
                }
            }
        }
        let files: Vec<FileFacts> = paths
            .iter()
            .map(|p| crate::scan::parse_source(p, ""))
            .collect();
        let index: FxHashMap<String, usize> = paths
            .iter()
            .enumerate()
            .map(|(i, p)| (p.clone(), i))
            .collect();
        let mut edges = Vec::new();
        let mut out = vec![Vec::new(); files.len()];
        let mut inc = vec![Vec::new(); files.len()];
        for (f, imps) in spec {
            let from = index[f];
            for t in imps {
                let target = match t.strip_prefix("npm:") {
                    Some(pkg) => Target::External(pkg.to_string()),
                    None => Target::File(index[t]),
                };
                if let Target::File(ti) = target {
                    inc[ti].push(edges.len());
                }
                out[from].push(edges.len());
                edges.push(Edge {
                    from,
                    target,
                    specifier: t.clone(),
                    line: 1,
                    col: 1,
                    is_type: false,
                    is_dynamic: false,
                    is_reexport: false,
                    names: vec![],
                    resolved: true,
                });
            }
        }
        let file_elem = files.iter().map(|f| elements.match_path(&f.path)).collect();
        let n = files.len();
        Graph {
            root: PathBuf::new(),
            files,
            index,
            edges,
            out,
            inc,
            packages: vec![],
            file_pkg: vec![None; n],
            elements,
            file_elem,
            stats: Stats::default(),
        }
    }

    /// Per-file resolutions, for the cache.
    pub fn resolutions(&self) -> Vec<Vec<(Target, bool)>> {
        self.out
            .iter()
            .map(|es| {
                es.iter()
                    .map(|&ei| (self.edges[ei].target.clone(), self.edges[ei].resolved))
                    .collect()
            })
            .collect()
    }

    pub fn set_elements(&mut self, elements: Elements) {
        self.file_elem = self
            .files
            .iter()
            .map(|f| elements.match_path(&f.path))
            .collect();
        self.elements = elements;
    }

    pub fn path(&self, i: usize) -> &str {
        &self.files[i].path
    }

    /// Internal, non-type edges from file `i`.
    pub fn deps(&self, i: usize, include_type: bool) -> impl Iterator<Item = (usize, &Edge)> {
        self.out[i].iter().filter_map(move |&ei| {
            let e = &self.edges[ei];
            match e.target {
                Target::File(t) if include_type || !e.is_type => Some((t, e)),
                _ => None,
            }
        })
    }

    pub fn importers(&self, i: usize, include_type: bool) -> impl Iterator<Item = (usize, &Edge)> {
        self.inc[i].iter().filter_map(move |&ei| {
            let e = &self.edges[ei];
            if include_type || !e.is_type {
                Some((e.from, e))
            } else {
                None
            }
        })
    }

    pub fn package_of(&self, i: usize) -> Option<&Package> {
        self.file_pkg[i].map(|p| &self.packages[p])
    }

    /// Label for an element instance, e.g. `worker:email` or `worker`.
    pub fn instance_label(&self, i: usize) -> Option<String> {
        self.file_elem[i]
            .as_ref()
            .map(|m| m.instance_label(&self.elements))
    }
}

fn resolve_one(
    resolver: &Resolver,
    abs_file: &Path,
    spec: &str,
    canon_root: &Path,
    index: &FxHashMap<String, usize>,
    packages: &[Package],
    ws_names: &FxHashMap<String, usize>,
    aliases: &[String],
) -> (Target, bool) {
    let classify = |p: &Path| -> Target {
        // The resolver follows symlinks (pnpm workspace links) and returns real paths.
        match p.strip_prefix(canon_root) {
            Ok(rel) => {
                let rel = to_slash(rel);
                if rel.contains("node_modules/") {
                    Target::External(package_name(spec))
                } else if let Some(&i) = index.get(&rel) {
                    Target::File(i)
                } else {
                    Target::Unscanned(rel)
                }
            }
            Err(_) => Target::External(package_name(spec)),
        }
    };
    if is_bare(spec) && package_name(spec).starts_with("node:") {
        return (Target::External(package_name(spec)), true);
    }
    match resolver.resolve_file(abs_file, spec) {
        Ok(res) => (classify(res.path()), true),
        Err(_) => {
            if !is_bare(spec) {
                return (Target::Unresolved, false);
            }
            let pkg = package_name(spec);
            if let Some(&pi) = ws_names.get(&pkg) {
                // Workspace package that resolves to build output (or has no node_modules link):
                // fall back to its source.
                let sub = spec[pkg.len()..].trim_start_matches('/');
                let dir = canon_root.join(&packages[pi].dir);
                let probe = dir.join("package.json");
                let candidates: Vec<String> = if sub.is_empty() {
                    vec!["./src/index".into(), "./index".into(), "./src".into()]
                } else {
                    vec![
                        format!("./src/{sub}"),
                        format!("./{sub}"),
                        format!("./src/{sub}/index"),
                    ]
                };
                for c in candidates {
                    if let Ok(r) = resolver.resolve_file(&probe, &c) {
                        return (classify(r.path()), true);
                    }
                }
                return (Target::Unscanned(packages[pi].dir.clone()), true);
            }
            if pkg.starts_with('#')
                || pkg.starts_with('~')
                || pkg.starts_with("@/")
                || pkg == "@"
                || aliases.iter().any(|a| spec.starts_with(a.as_str()))
            {
                return (Target::Unresolved, false);
            }
            // Not installed, not an alias: treat it as the npm package it names.
            (Target::External(pkg), true)
        }
    }
}
