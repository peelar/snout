//! `snout.jsonc`: elements, rules, glossary and inference settings.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use indexmap::IndexMap;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const CONFIG_FILE: &str = "snout.jsonc";

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Config {
    #[serde(rename = "$schema", default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    /// Globs of files to analyze, relative to the config file. Default: every JS/TS file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub include: Vec<String>,
    /// Globs to skip, added to the built-in excludes (node_modules, dist, generated, .next).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<String>,
    /// Treat test files (`*.test.*`, `*.spec.*`, `__tests__/`) as part of the graph. Default: false.
    #[serde(default, skip_serializing_if = "is_false")]
    pub include_tests: bool,
    /// Named architectural units. The first element whose path matches a file owns it.
    #[serde(default)]
    pub elements: IndexMap<String, Element>,
    #[serde(default)]
    pub rules: Vec<Rule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub glossary: Option<Glossary>,
    #[serde(default)]
    pub infer: Infer,
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Element {
    /// Shorthand: just the path pattern.
    Path(String),
    Full(ElementDef),
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ElementDef {
    /// Path pattern. `*` matches one segment part, `**` any depth, `{name}` captures a segment.
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Per-file limits for files in this element (a "profile").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<Limits>,
}

impl Element {
    pub fn path(&self) -> &str {
        match self {
            Element::Path(p) => p,
            Element::Full(d) => &d.path,
        }
    }
    pub fn limits(&self) -> Option<&Limits> {
        match self {
            Element::Path(_) => None,
            Element::Full(d) => d.limits.as_ref(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Limits {
    /// Max React components exported from one file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exported_components: Option<usize>,
    /// Max React components defined in one file (exported or not).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub components: Option<usize>,
    /// Max exports of any kind (types excluded) from one file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exports: Option<usize>,
    /// Max lines per file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<usize>,
    /// The file name (without extension) must equal its main export, e.g. `Button.tsx` exports `Button`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_name_matches_export: Option<bool>,
    /// Max source files directly inside one folder of this element.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files_per_folder: Option<usize>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    #[default]
    Error,
    Warn,
    Off,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Rule {
    /// Stable identifier shown in diagnostics and used in suppressions.
    pub id: String,
    #[serde(default)]
    pub severity: Severity,
    /// Why the rule exists. Shown with every finding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// What to do instead. Shown with every finding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
    /// Where the rule was decided (ADR, grilling session, PR).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided: Option<String>,
    #[serde(flatten)]
    pub kind: RuleKind,
    /// Examples checked whenever the config loads (imports, layers and entrypoint rules): `ok: true` must pass, `ok: false` must be flagged.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tests: Vec<RuleTest>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum RuleKind {
    /// Restrict what files in `from` may import.
    Imports {
        /// Selector of importing files: element name, `element:{cap}`, or path glob.
        from: String,
        /// If set, only these targets are allowed (internal files). `{cap}` refers to the importer's capture.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        allow: Option<Vec<String>>,
        /// Targets that are never allowed. `npm:<glob>` matches external packages.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        forbid: Vec<String>,
        /// Also check `import type`. Default: false.
        #[serde(default, skip_serializing_if = "is_false")]
        include_type_imports: bool,
        /// Importers matching these selectors are exempt from the rule.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        except: Vec<String>,
    },
    /// Ordered layers: a layer may import itself and layers after it, never layers before it.
    Layers { order: Vec<String> },
    /// No import cycles among files matching `in` (default: all).
    Cycles {
        #[serde(default, rename = "in", skip_serializing_if = "Option::is_none")]
        scope: Option<String>,
        /// `file` (default) or `element`.
        #[serde(default)]
        level: CycleLevel,
    },
    /// Files outside an element instance may only import its entry files.
    Entrypoint {
        element: String,
        /// Entry files relative to the instance root. Default: `index.ts`, `index.tsx`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        entry: Vec<String>,
    },
    /// Files that match `match` must live in `mustBeIn`.
    Placement {
        #[serde(rename = "match")]
        matcher: Matcher,
        #[serde(rename = "mustBeIn")]
        must_be_in: Vec<String>,
    },
    /// Folder hygiene inside `in`.
    Folders {
        #[serde(rename = "in")]
        scope: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_files: Option<usize>,
        /// Folder names that are not allowed, e.g. `utils`, `helpers`, `misc`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        banned_names: Vec<String>,
    },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum CycleLevel {
    #[default]
    File,
    Element,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Matcher {
    /// Class extends a class with this name (glob).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extends: Option<String>,
    /// File calls a function with this name (glob), e.g. `defineWorker`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calls: Option<String>,
    /// File exports a name matching this glob, e.g. `*Worker`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exports: Option<String>,
    /// File imports a module matching this glob, e.g. `npm:bullmq`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imports: Option<String>,
    /// File name glob (no folders), e.g. `*-billing.*`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    /// Limit matching to files under this glob.
    #[serde(default, rename = "in", skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuleTest {
    /// File path of the example, relative to the config.
    pub file: String,
    /// Import target (path or `npm:pkg`) for import-style rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imports: Option<String>,
    /// `true` = must pass, `false` = must be flagged.
    pub ok: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Glossary {
    #[serde(default)]
    pub severity: Severity,
    /// Canonical term -> definition and forbidden synonyms.
    pub terms: IndexMap<String, Term>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Term {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub means: Option<String>,
    /// Synonyms to flag in identifiers and file names.
    pub avoid: Vec<String>,
    /// Only check files under these globs (a bounded context). Default: everywhere.
    #[serde(default, rename = "in", skip_serializing_if = "Vec::is_empty")]
    pub scope: Vec<String>,
    /// Paths and identifiers where the synonyms are fine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub except: Option<TermExcept>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TermExcept {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    /// Identifier globs, e.g. `*Email*` for an external API's field names.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub identifiers: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Infer {
    /// New dependencies between peer element instances: a warning, or an error when it closes a cycle.
    #[serde(default = "warn")]
    pub new_element_edge: Severity,
    /// Flag near-copies of a top-level function or class elsewhere in the same package.
    #[serde(default = "warn")]
    pub duplicate_code: Severity,
    /// Flag imports of packages the importing package.json does not declare (phantom dependencies).
    #[serde(default = "error")]
    pub undeclared_dependency: Severity,
}

fn warn() -> Severity {
    Severity::Warn
}
fn error() -> Severity {
    Severity::Error
}

impl Default for Infer {
    fn default() -> Self {
        Self {
            new_element_edge: Severity::Warn,
            duplicate_code: Severity::Warn,
            undeclared_dependency: Severity::Error,
        }
    }
}

pub fn find_config(start: &Path) -> Option<PathBuf> {
    let mut dir = Some(start);
    while let Some(d) = dir {
        let p = d.join(CONFIG_FILE);
        if p.is_file() {
            return Some(p);
        }
        dir = d.parent();
    }
    None
}

pub fn load(path: &Path) -> Result<Config> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    parse(&text).with_context(|| format!("in {}", path.display()))
}

pub fn parse(text: &str) -> Result<Config> {
    let value: Option<serde_json::Value> =
        jsonc_parser::parse_to_serde_value(text, &Default::default())
            .map_err(|e| anyhow::anyhow!("invalid JSONC: {e}"))?;
    let value = value.unwrap_or(serde_json::Value::Object(Default::default()));
    let cfg: Config =
        serde_json::from_value(value).map_err(|e| anyhow::anyhow!("invalid config: {e}"))?;
    validate(&cfg)?;
    Ok(cfg)
}

fn validate(cfg: &Config) -> Result<()> {
    let mut seen = std::collections::HashSet::new();
    for r in &cfg.rules {
        if !seen.insert(&r.id) {
            bail!("duplicate rule id `{}`", r.id);
        }
        let empty = match &r.kind {
            RuleKind::Imports { allow, forbid, .. } => allow.is_none() && forbid.is_empty(),
            RuleKind::Layers { order } => order.len() < 2,
            RuleKind::Placement {
                matcher,
                must_be_in,
            } => {
                must_be_in.is_empty()
                    || (matcher.extends.is_none()
                        && matcher.calls.is_none()
                        && matcher.exports.is_none()
                        && matcher.imports.is_none()
                        && matcher.file_name.is_none())
            }
            RuleKind::Folders {
                max_files,
                banned_names,
                ..
            } => max_files.is_none() && banned_names.is_empty(),
            _ => false,
        };
        if empty {
            bail!(
                "rule `{}` checks nothing (imports needs allow or forbid, layers needs 2+ layers, placement needs a match and mustBeIn, folders needs maxFiles or bannedNames)",
                r.id
            );
        }
    }
    Ok(())
}

pub fn json_schema() -> String {
    let schema = schemars::schema_for!(Config);
    serde_json::to_string_pretty(&schema).unwrap()
}
