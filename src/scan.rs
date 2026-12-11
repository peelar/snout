//! Walk the repo and extract per-file facts with the Oxc parser.

use std::path::Path;

use anyhow::Result;
use globset::{Glob, GlobSet, GlobSetBuilder};
use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType, Span};
use oxc_syntax::scope::ScopeFlags;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::config::Config;

pub const SOURCE_EXTS: &[&str] = &[
    "ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs", "vue", "svelte",
];

pub const BUILTIN_EXCLUDES: &[&str] = &[
    "**/node_modules/**",
    "**/dist/**",
    "**/build/**",
    "**/.next/**",
    "**/.turbo/**",
    "**/coverage/**",
    "**/generated/**",
    "**/__generated__/**",
    "**/*.generated.*",
    "**/*.d.ts",
    "**/.snout/**",
    "doc/**",
    "docs/**",
    "**/examples/**",
];

pub const TEST_GLOBS: &[&str] = &[
    "**/*.test.*",
    "**/*.spec.*",
    "**/__tests__/**",
    "**/__mocks__/**",
    "**/__fixtures__/**",
    "**/fixtures/**",
    "**/e2e/**",
    "**/*.stories.*",
    "**/test/**",
    "**/tests/**",
    "**/*.test-utils.*",
    "**/test-utils/**",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileFacts {
    /// Path relative to the root, `/`-separated.
    pub path: String,
    pub lines: usize,
    pub imports: Vec<ImportFact>,
    pub exports: Vec<ExportFact>,
    pub classes: Vec<ClassFact>,
    /// Names of called functions (deduplicated).
    pub calls: Vec<String>,
    /// Declared identifiers for naming checks.
    pub idents: Vec<IdentFact>,
    pub components: Vec<ComponentFact>,
    /// Top-level functions and classes with a fingerprint of their body, for duplicate detection.
    pub decls: Vec<DeclFact>,
    /// `// snout-ignore <rule>: <reason>` comments: (line they apply to, rule id, reason).
    pub suppressions: Vec<Suppression>,
    pub parse_error: bool,
    /// Generated or minified code (an `@generated` / `DO NOT EDIT` header, or very long lines).
    pub generated: bool,
}

fn looks_generated(text: &str) -> bool {
    let mut end = text.len().min(600);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let head = text[..end].to_ascii_lowercase();
    let lines = text.lines().count().max(1);
    head.contains("@generated")
        || head.contains("do not edit")
        || head.contains("auto-generated")
        || text.len() / lines > 250
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeclFact {
    pub name: String,
    pub line: u32,
    pub tokens: usize,
    /// Sorted, deduplicated hashes of 4-token shingles.
    pub shingles: Vec<u32>,
    /// Same, with identifiers replaced by a placeholder (catches copies with renamed variables).
    pub norm_shingles: Vec<u32>,
}

const JS_KEYWORDS: &[&str] = &[
    "async",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "default",
    "delete",
    "do",
    "else",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "function",
    "if",
    "import",
    "in",
    "instanceof",
    "let",
    "new",
    "null",
    "of",
    "return",
    "static",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "undefined",
    "var",
    "void",
    "while",
    "yield",
    "type",
    "interface",
    "as",
    "satisfies",
];

/// Tokenize code roughly (words and single punctuation, comments skipped) and hash 4-token shingles.
pub fn shingles(code: &str) -> (usize, Vec<u32>) {
    shingles_with(code, false)
}

pub fn shingles_with(code: &str, normalize: bool) -> (usize, Vec<u32>) {
    let b = code.as_bytes();
    let mut toks: Vec<&[u8]> = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
        } else if c == b'/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if c == b'/' && b.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i += 2;
        } else if c == b'"' || c == b'\'' || c == b'`' {
            // A string literal is one token, kept as written even when names are normalized:
            // wrappers that differ only in their string arguments are not copies.
            let s = i;
            i += 1;
            while i < b.len() && b[i] != c {
                if b[i] == b'\\' {
                    i += 1;
                }
                i += 1;
            }
            i = (i + 1).min(b.len());
            toks.push(&b[s..i]);
        } else if c.is_ascii_alphanumeric() || c == b'_' || c == b'$' {
            let s = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'$') {
                i += 1;
            }
            let w = &b[s..i];
            let is_ident = !w[0].is_ascii_digit() && !JS_KEYWORDS.iter().any(|k| k.as_bytes() == w);
            toks.push(if normalize && is_ident { b"_" } else { w });
        } else {
            toks.push(&b[i..i + 1]);
            i += 1;
        }
    }
    let mut out: Vec<u32> = toks
        .windows(4)
        .map(|w| {
            let mut h = xxhash_rust::xxh3::Xxh3::new();
            for t in w {
                h.update(t);
                h.update(b" ");
            }
            h.digest() as u32
        })
        .collect();
    out.sort_unstable();
    out.dedup();
    (toks.len(), out)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Suppression {
    /// 0 = whole file.
    pub line: u32,
    pub rule: String,
    pub reason: Option<String>,
}

fn parse_suppressions(text: &str) -> Vec<Suppression> {
    let mut out = Vec::new();
    if !text.contains("snout-ignore") {
        return out;
    }
    for (i, l) in text.lines().enumerate() {
        let Some(pos) = l.find("snout-ignore") else {
            continue;
        };
        let rest = &l[pos + "snout-ignore".len()..];
        let (file_level, rest) = match rest.strip_prefix("-file") {
            Some(r) => (true, r),
            None => (false, rest),
        };
        let rest = rest.trim().trim_end_matches("*/").trim();
        let (rule, reason) = match rest.split_once(':') {
            Some((r, why)) => (
                r.trim(),
                Some(why.trim().to_string()).filter(|s| !s.is_empty()),
            ),
            None => (rest, None),
        };
        if rule.is_empty() {
            continue;
        }
        // A comment alone on its line applies to the next line; a trailing comment to its own line.
        let code_before = l[..pos]
            .trim_end()
            .trim_end_matches("//")
            .trim_end_matches("/*")
            .trim();
        let line = if file_level {
            0
        } else if code_before.is_empty() {
            i as u32 + 2
        } else {
            i as u32 + 1
        };
        out.push(Suppression {
            line,
            rule: rule.to_string(),
            reason,
        });
    }
    out
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportFact {
    pub specifier: String,
    pub line: u32,
    pub col: u32,
    pub is_type: bool,
    pub is_dynamic: bool,
    pub is_reexport: bool,
    /// Imported names (`default`, `*` for namespace).
    pub names: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportFact {
    pub name: String,
    pub line: u32,
    pub is_type: bool,
    pub is_reexport: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClassFact {
    pub name: String,
    pub extends: Option<String>,
    pub line: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IdentFact {
    pub name: String,
    pub line: u32,
    pub col: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComponentFact {
    pub name: String,
    pub line: u32,
    pub exported: bool,
}

pub struct FileSet {
    pub files: Vec<String>,
    /// (mtime ns, size) per file, same order as `files`.
    pub meta: Vec<(u128, u64)>,
    /// package.json / tsconfig files with mtimes: they change how imports resolve.
    pub resolution_inputs: Vec<(String, u128)>,
}

fn mtime_ns(m: &std::fs::Metadata) -> u128 {
    m.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

/// Brackets are literal (Next.js `[id]`, `[...slug]` folders), not character classes.
pub fn literal_brackets(pat: &str) -> String {
    pat.replace('[', "\u{0}")
        .replace(']', "[]]")
        .replace('\u{0}', "[[]")
}

/// `*` stays inside one path segment; `**` crosses folders.
fn make_glob(pat: &str) -> std::result::Result<Glob, globset::Error> {
    globset::GlobBuilder::new(&literal_brackets(pat))
        .literal_separator(true)
        .build()
}

pub fn glob(pat: &str) -> std::result::Result<globset::GlobMatcher, globset::Error> {
    make_glob(pat).map(|g| g.compile_matcher())
}

/// Package-name glob: `*` matches across `/`, so `npm:*` covers `@scope/name`.
pub fn package_glob(pat: &str) -> std::result::Result<globset::GlobMatcher, globset::Error> {
    Glob::new(pat).map(|g| g.compile_matcher())
}

pub fn build_globset(globs: &[impl AsRef<str>]) -> Result<GlobSet> {
    let mut b = GlobSetBuilder::new();
    for g in globs {
        b.add(make_glob(g.as_ref())?);
    }
    Ok(b.build()?)
}

pub fn is_test_path(path: &str) -> bool {
    static SET: std::sync::OnceLock<GlobSet> = std::sync::OnceLock::new();
    SET.get_or_init(|| build_globset(TEST_GLOBS).unwrap())
        .is_match(path)
}

/// List source files under `root`, honoring .gitignore, built-in excludes and config globs.
pub fn list_files(root: &Path, cfg: &Config) -> Result<FileSet> {
    let include = if cfg.include.is_empty() {
        None
    } else {
        Some(build_globset(&cfg.include)?)
    };
    let mut excl: Vec<String> = BUILTIN_EXCLUDES.iter().map(|s| s.to_string()).collect();
    excl.extend(cfg.exclude.iter().cloned());
    if !cfg.include_tests {
        excl.extend(TEST_GLOBS.iter().map(|s| s.to_string()));
    }
    let exclude = build_globset(&excl)?;

    let walker = ignore::WalkBuilder::new(root)
        .hidden(true)
        .git_ignore(true)
        .git_exclude(true)
        .require_git(false)
        .filter_entry(|e| {
            let n = e.file_name().to_string_lossy();
            !(n == "node_modules" || n == ".git" || n == "dist" || n == ".next" || n == ".turbo")
        })
        .build_parallel();

    enum Hit {
        Source(String, u128, u64),
        Input(String, u128),
    }
    let (tx, rx) = std::sync::mpsc::channel::<Hit>();
    walker.run(|| {
        let tx = tx.clone();
        let include = include.clone();
        let exclude = exclude.clone();
        Box::new(move |entry| {
            let Ok(entry) = entry else {
                return ignore::WalkState::Continue;
            };
            if !entry.file_type().is_some_and(|t| t.is_file()) {
                return ignore::WalkState::Continue;
            }
            let p = entry.path();
            let name = entry.file_name().to_string_lossy();
            if name == "package.json"
                || (name.starts_with("tsconfig") && name.ends_with(".json"))
                || name == "jsconfig.json"
            {
                if let (Ok(rel), Ok(m)) = (p.strip_prefix(root), entry.metadata()) {
                    let _ = tx.send(Hit::Input(to_slash(rel), mtime_ns(&m)));
                }
                return ignore::WalkState::Continue;
            }
            let Some(ext) = p.extension().and_then(|e| e.to_str()) else {
                return ignore::WalkState::Continue;
            };
            if !SOURCE_EXTS.contains(&ext) {
                return ignore::WalkState::Continue;
            }
            let Ok(rel) = p.strip_prefix(root) else {
                return ignore::WalkState::Continue;
            };
            let rel = to_slash(rel);
            if exclude.is_match(&rel) {
                return ignore::WalkState::Continue;
            }
            if let Some(inc) = &include
                && !inc.is_match(&rel)
            {
                return ignore::WalkState::Continue;
            }
            let (mt, size) = entry
                .metadata()
                .map(|m| (mtime_ns(&m), m.len()))
                .unwrap_or((0, 0));
            let _ = tx.send(Hit::Source(rel, mt, size));
            ignore::WalkState::Continue
        })
    });
    drop(tx);
    let mut srcs = Vec::new();
    let mut resolution_inputs = Vec::new();
    for h in rx {
        match h {
            Hit::Source(p, m, s) => srcs.push((p, (m, s))),
            Hit::Input(p, m) => resolution_inputs.push((p, m)),
        }
    }
    srcs.sort();
    resolution_inputs.sort();
    let (files, meta) = srcs.into_iter().unzip();
    Ok(FileSet {
        files,
        meta,
        resolution_inputs,
    })
}

pub fn to_slash(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

pub fn parse_all(root: &Path, files: &[String]) -> Vec<FileFacts> {
    files
        .par_iter()
        .map(|rel| {
            let abs = root.join(rel);
            let text = std::fs::read_to_string(&abs).unwrap_or_default();
            parse_source(rel, &text)
        })
        .collect()
}

pub fn parse_source(rel: &str, file_text: &str) -> FileFacts {
    let allocator = Allocator::default();
    let is_sfc = crate::sfc::is_sfc(rel);
    let script;
    let (text, source_type) = if is_sfc {
        let (code, source_type) = crate::sfc::script(file_text);
        script = code;
        (script.as_str(), source_type)
    } else {
        (
            file_text,
            SourceType::from_path(rel).unwrap_or_else(|_| SourceType::tsx()),
        )
    };
    let ret = Parser::new(&allocator, text, source_type).parse();
    let lines = LineIndex::new(text);

    let mut facts = FileFacts {
        path: rel.to_string(),
        lines: file_text.lines().count(),
        imports: vec![],
        exports: vec![],
        classes: vec![],
        calls: vec![],
        idents: vec![],
        components: vec![],
        decls: vec![],
        suppressions: parse_suppressions(text),
        parse_error: ret.fatal_error,
        generated: looks_generated(file_text),
    };

    let mr = &ret.module_record;
    // Static imports: group names per statement.
    let mut by_stmt: Vec<(Span, ImportFact)> = Vec::new();
    for entry in mr.import_entries.iter() {
        let name = match &entry.import_name {
            oxc_syntax::module_record::ImportImportName::Name(n) => n.name.to_string(),
            oxc_syntax::module_record::ImportImportName::NamespaceObject => "*".into(),
            oxc_syntax::module_record::ImportImportName::Default(_) => "default".into(),
            oxc_syntax::module_record::ImportImportName::Source(_) => "source".into(),
            #[allow(unreachable_patterns)]
            _ => "?".into(),
        };
        if let Some((_, f)) = by_stmt.iter_mut().find(|(s, _)| *s == entry.statement_span) {
            f.names.push(name);
            f.is_type &= entry.is_type;
        } else {
            let (line, col) = lines.pos(entry.module_request.span.start);
            by_stmt.push((
                entry.statement_span,
                ImportFact {
                    specifier: entry.module_request.name.to_string(),
                    line,
                    col,
                    is_type: entry.is_type,
                    is_dynamic: false,
                    is_reexport: false,
                    names: vec![name],
                },
            ));
        }
    }
    // Side-effect imports (`import "x"`) and re-exports appear only in requested_modules.
    for (spec, reqs) in mr.requested_modules.iter() {
        for req in reqs.iter() {
            if by_stmt.iter().any(|(s, _)| *s == req.statement_span) {
                continue;
            }
            let (line, col) = lines.pos(req.span.start);
            by_stmt.push((
                req.statement_span,
                ImportFact {
                    specifier: spec.to_string(),
                    line,
                    col,
                    is_type: req.is_type,
                    is_dynamic: false,
                    is_reexport: !req.is_import,
                    names: vec![],
                },
            ));
        }
    }
    for d in mr.dynamic_imports.iter() {
        let raw = d.module_request.source_text(text);
        let spec = raw.trim_matches(|c| c == '"' || c == '\'' || c == '`');
        if spec.len() + 2 != raw.len() || spec.contains("${") {
            continue; // not a static string
        }
        let (line, col) = lines.pos(d.span.start);
        by_stmt.push((
            d.span,
            ImportFact {
                specifier: spec.to_string(),
                line,
                col,
                is_type: false,
                is_dynamic: true,
                is_reexport: false,
                names: vec![],
            },
        ));
    }
    by_stmt.sort_by_key(|(s, _)| s.start);
    facts.imports = by_stmt.into_iter().map(|(_, f)| f).collect();

    for e in mr
        .local_export_entries
        .iter()
        .chain(mr.indirect_export_entries.iter())
    {
        let name = match &e.export_name {
            oxc_syntax::module_record::ExportExportName::Name(n) => n.name.to_string(),
            oxc_syntax::module_record::ExportExportName::Default(_) => "default".into(),
            _ => continue,
        };
        let (line, _) = lines.pos(e.span.start);
        facts.exports.push(ExportFact {
            name,
            line,
            is_type: e.is_type,
            is_reexport: e.module_request.is_some(),
        });
    }

    // A Vue or Svelte file is a component: its default export, whatever the script declares.
    if is_sfc && !facts.exports.iter().any(|e| e.name == "default") {
        facts.exports.push(ExportFact {
            name: "default".into(),
            line: 1,
            is_type: false,
            is_reexport: false,
        });
    }

    let mut v = FactVisitor {
        text,
        lines: &lines,
        facts: &mut facts,
        top: None,
        depth: 0,
        jsx_file: source_type.is_jsx(),
    };
    v.visit_program(&ret.program);
    let FactVisitor { .. } = v;

    // Resolve default export to its local component name when possible.
    let exported: std::collections::HashSet<String> = mr
        .local_export_entries
        .iter()
        .filter_map(|e| match &e.local_name {
            oxc_syntax::module_record::ExportLocalName::Name(n) => Some(n.name.to_string()),
            oxc_syntax::module_record::ExportLocalName::Default(n) => Some(n.name.to_string()),
            _ => None,
        })
        .collect();
    for c in &mut facts.components {
        if exported.contains(&c.name) {
            c.exported = true;
        }
    }
    facts.calls.sort();
    facts.calls.dedup();
    facts.imports.sort_by_key(|i| (i.line, i.col));
    facts
}

struct LineIndex {
    starts: Vec<u32>,
}

impl LineIndex {
    fn new(text: &str) -> Self {
        let mut starts = vec![0u32];
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' {
                starts.push(i as u32 + 1);
            }
        }
        Self { starts }
    }
    fn pos(&self, offset: u32) -> (u32, u32) {
        let line = match self.starts.binary_search(&offset) {
            Ok(i) => i,
            Err(i) => i - 1,
        };
        (line as u32 + 1, offset - self.starts[line] + 1)
    }
}

struct TopDecl {
    name: String,
    line: u32,
    has_jsx: bool,
    is_fn: bool,
}

struct FactVisitor<'v> {
    text: &'v str,
    lines: &'v LineIndex,
    facts: &'v mut FileFacts,
    /// Current top-level declaration, for component detection.
    top: Option<TopDecl>,
    depth: u32,
    jsx_file: bool,
}

fn is_pascal(name: &str) -> bool {
    name.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        && name.chars().any(|c| c.is_ascii_lowercase())
}

fn callee_name<'a>(e: &Expression<'a>) -> Option<String> {
    match e {
        Expression::Identifier(id) => Some(id.name.to_string()),
        Expression::StaticMemberExpression(m) => Some(m.property.name.to_string()),
        _ => None,
    }
}

impl<'v> FactVisitor<'v> {
    fn ident(&mut self, name: &str, span: Span) {
        let (line, col) = self.lines.pos(span.start);
        self.facts.idents.push(IdentFact {
            name: name.to_string(),
            line,
            col,
        });
    }

    fn top_level_stmt(&mut self, stmt: &Statement<'_>) {
        // Find the declaration that could be a component.
        let decl: Option<(String, Span, bool)> = match stmt {
            Statement::FunctionDeclaration(f) => {
                f.id.as_ref().map(|id| (id.name.to_string(), f.span, true))
            }
            Statement::VariableDeclaration(v) => first_fn_var(v),
            Statement::ExportDeclaration(e) => match &e.declaration {
                Declaration::FunctionDeclaration(f) => {
                    f.id.as_ref().map(|id| (id.name.to_string(), f.span, true))
                }
                Declaration::VariableDeclaration(v) => first_fn_var(v),
                _ => None,
            },
            Statement::ExportDefaultDeclaration(e) => match &e.declaration {
                ExportDefaultDeclarationKind::FunctionDeclaration(f) => {
                    let name =
                        f.id.as_ref()
                            .map(|id| id.name.to_string())
                            .unwrap_or_else(|| "default".into());
                    Some((name, f.span, true))
                }
                _ => None,
            },
            _ => None,
        };
        let class_decl: Option<(String, Span)> = match stmt {
            Statement::ClassDeclaration(c) => c.id.as_ref().map(|id| (id.name.to_string(), c.span)),
            Statement::ExportDeclaration(e) => match &e.declaration {
                Declaration::ClassDeclaration(c) => {
                    c.id.as_ref().map(|id| (id.name.to_string(), c.span))
                }
                _ => None,
            },
            _ => None,
        };
        let fp_target = decl
            .as_ref()
            .filter(|d| d.2)
            .map(|d| (d.0.clone(), d.1))
            .or(class_decl);
        if let Some((name, span)) = fp_target {
            let code = &self.text[span.start as usize..span.end as usize];
            let (tokens, sh) = shingles(code);
            if tokens >= 40 {
                let (line, _) = self.lines.pos(span.start);
                let (_, nsh) = shingles_with(code, true);
                self.facts.decls.push(DeclFact {
                    name,
                    line,
                    tokens,
                    shingles: sh,
                    norm_shingles: nsh,
                });
            }
        }
        if let Some((name, span, is_fn)) = decl {
            let (line, _) = self.lines.pos(span.start);
            self.top = Some(TopDecl {
                name,
                line,
                has_jsx: false,
                is_fn,
            });
        }
        self.visit_statement(stmt);
        if let Some(t) = self.top.take()
            && t.has_jsx
            && t.is_fn
            && (is_pascal(&t.name) || t.name == "default")
        {
            let exported = matches!(stmt, Statement::ExportDefaultDeclaration(_));
            self.facts.components.push(ComponentFact {
                name: t.name,
                line: t.line,
                exported,
            });
        }
    }
}

fn first_fn_var(v: &VariableDeclaration<'_>) -> Option<(String, Span, bool)> {
    let d = v.declarations.first()?;
    let BindingPattern::BindingIdentifier(id) = &d.id else {
        return None;
    };
    let init = d.init.as_ref()?;
    let is_fn = is_fn_expr(init);
    Some((id.name.to_string(), d.span, is_fn))
}

fn is_fn_expr(e: &Expression<'_>) -> bool {
    match e.get_inner_expression() {
        Expression::ArrowFunctionExpression(_) | Expression::FunctionExpression(_) => true,
        // memo(...), forwardRef(...), styled wrappers
        Expression::CallExpression(c) => c
            .arguments
            .iter()
            .any(|a| a.as_expression().is_some_and(is_fn_expr)),
        _ => false,
    }
}

impl<'a, 'v> Visit<'a> for FactVisitor<'v> {
    fn visit_program(&mut self, it: &Program<'a>) {
        for stmt in it.body.iter() {
            self.top_level_stmt(stmt);
        }
    }

    fn visit_binding_identifier(&mut self, it: &BindingIdentifier<'a>) {
        // Top-level names plus the parameters and locals of top-level functions.
        if self.depth <= 1 {
            self.ident(it.name.as_str(), it.span);
        }
    }

    fn visit_function(&mut self, it: &Function<'a>, flags: ScopeFlags) {
        if let Some(id) = &it.id {
            self.ident(id.name.as_str(), id.span);
        }
        // Parameters count as declared names; locals inside bodies do not.
        self.depth += 1;
        walk::walk_function(self, it, flags);
        self.depth -= 1;
    }

    fn visit_arrow_function_expression(&mut self, it: &ArrowFunctionExpression<'a>) {
        self.depth += 1;
        walk::walk_arrow_function_expression(self, it);
        self.depth -= 1;
    }

    fn visit_class(&mut self, it: &Class<'a>) {
        let name = it
            .id
            .as_ref()
            .map(|i| i.name.to_string())
            .unwrap_or_default();
        if let Some(id) = &it.id {
            self.ident(id.name.as_str(), id.span);
        }
        let extends = it
            .heritage
            .as_ref()
            .and_then(|h| callee_name(&h.expression));
        let (line, _) = self.lines.pos(it.span.start);
        self.facts.classes.push(ClassFact {
            name,
            extends,
            line,
        });
        for el in it.body.body.iter() {
            if let ClassElement::MethodDefinition(m) = el {
                if let Some(n) = m.key.static_name()
                    && let Some(s) = n.as_str()
                {
                    self.ident(s, m.key.span());
                }
            } else if let ClassElement::PropertyDefinition(p) = el
                && let Some(n) = p.key.static_name()
                && let Some(s) = n.as_str()
            {
                self.ident(s, p.key.span());
            }
        }
        self.depth += 1;
        walk::walk_class(self, it);
        self.depth -= 1;
    }

    fn visit_ts_interface_declaration(&mut self, it: &TSInterfaceDeclaration<'a>) {
        self.ident(it.id.name.as_str(), it.id.span);
        for sig in it.body.body.iter() {
            if let TSSignature::TSPropertySignature(p) = sig
                && let Some(n) = p.key.static_name()
                && let Some(s) = n.as_str()
            {
                self.ident(s, p.key.span());
            }
        }
    }

    fn visit_import_declaration(&mut self, _it: &ImportDeclaration<'a>) {
        // Imported names belong to the module that declares them.
    }

    fn visit_ts_type_alias_declaration(&mut self, it: &TSTypeAliasDeclaration<'a>) {
        self.ident(it.id.name.as_str(), it.id.span);
    }

    fn visit_ts_enum_declaration(&mut self, it: &TSEnumDeclaration<'a>) {
        self.ident(it.id.name.as_str(), it.id.span);
    }

    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        if let Some(n) = callee_name(&it.callee) {
            // CommonJS `require("x")` counts as an import.
            if n == "require"
                && matches!(it.callee, Expression::Identifier(_))
                && let Some(Argument::StringLiteral(s)) = it.arguments.first()
            {
                let (line, col) = self.lines.pos(s.span.start);
                self.facts.imports.push(ImportFact {
                    specifier: s.value.display().to_string(),
                    line,
                    col,
                    is_type: false,
                    is_dynamic: false,
                    is_reexport: false,
                    names: vec![],
                });
            }
            self.facts.calls.push(n);
        }
        walk::walk_call_expression(self, it);
    }

    fn visit_jsx_element(&mut self, it: &JSXElement<'a>) {
        if let Some(t) = &mut self.top {
            t.has_jsx = true;
        }
        let _ = self.jsx_file;
        walk::walk_jsx_element(self, it);
    }

    fn visit_jsx_fragment(&mut self, it: &JSXFragment<'a>) {
        if let Some(t) = &mut self.top {
            t.has_jsx = true;
        }
        walk::walk_jsx_fragment(self, it);
    }
}

#[cfg(test)]
mod glob_tests {
    use super::*;

    #[test]
    fn glob_semantics() {
        let cases: &[(&str, &str, bool)] = &[
            ("src/*", "src/meta.cjs", true),
            ("src/*", "src/extract/index.mjs", false),
            ("src/**", "src/extract/index.mjs", true),
            ("**/__tests__/**", "apps/x/src/__tests__/a.ts", true),
            ("**/test/**", "test/utl/a.mjs", true),
            ("src/app/[id]/**", "src/app/[id]/page.tsx", true),
            ("src/app/[id]/**", "src/app/i/page.tsx", false),
        ];
        for (pat, path, want) in cases {
            assert_eq!(glob(pat).unwrap().is_match(path), *want, "{pat} vs {path}");
        }
        assert!(package_glob("*").unwrap().is_match("@acme/sdk"));
        assert!(package_glob("@acme/*").unwrap().is_match("@acme/sdk"));
        assert!(!package_glob("lodash").unwrap().is_match("lodash-es"));
    }
}
