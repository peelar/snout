//! Element path patterns (`apps/{app}/src/workers/{name}/**`) and rule selectors.

use anyhow::{Result, bail};
use globset::GlobMatcher;
use regex::Regex;
use serde::Serialize;

use crate::config::{Element, Limits};

pub struct ElementDefC {
    pub name: String,
    pub pattern: String,
    re: Regex,
    pub captures: Vec<String>,
    pub limits: Option<Limits>,
}

pub struct Elements {
    pub defs: Vec<ElementDefC>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ElementMatch {
    pub elem: usize,
    pub captures: Vec<(String, String)>,
    /// Instance root directory, e.g. `apps/x/src/workers/email`.
    pub root: String,
}

impl ElementMatch {
    pub fn instance_label(&self, els: &Elements) -> String {
        let name = &els.defs[self.elem].name;
        if self.captures.is_empty() {
            name.clone()
        } else {
            let caps: Vec<&str> = self.captures.iter().map(|(_, v)| v.as_str()).collect();
            format!("{name}:{}", caps.join("/"))
        }
    }
    pub fn capture(&self, k: &str) -> Option<&str> {
        self.captures
            .iter()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.as_str())
    }
}

/// Convert a path pattern to a regex. Returns (regex source, capture names).
fn pattern_to_regex(pat: &str) -> Result<(String, Vec<String>)> {
    let mut out = String::new();
    let mut caps = Vec::new();
    let chars: Vec<char> = pat.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '*' if chars.get(i + 1) == Some(&'*') => {
                // `**/` = zero or more dirs; trailing `**` = anything.
                if chars.get(i + 2) == Some(&'/') {
                    out.push_str("(?:[^/]+/)*");
                    i += 3;
                } else {
                    out.push_str(".*");
                    i += 2;
                }
                continue;
            }
            '*' => out.push_str("[^/]*"),
            '?' => out.push_str("[^/]"),
            '{' => {
                let end = pat[i..].find('}').map(|e| e + i);
                let Some(end) = end else {
                    bail!("unclosed `{{` in pattern `{pat}`")
                };
                let name: String = chars[i + 1..end].iter().collect();
                if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                    bail!("bad capture `{{{name}}}` in pattern `{pat}`");
                }
                out.push_str(&format!("(?P<{name}>[^/]+)"));
                caps.push(name);
                i = end + 1;
                continue;
            }
            c => out.push_str(&regex::escape(&c.to_string())),
        }
        i += 1;
    }
    Ok((out, caps))
}

impl Elements {
    pub fn compile(defs: &indexmap::IndexMap<String, Element>) -> Result<Elements> {
        let mut out = Vec::new();
        for (name, el) in defs {
            let pat = el.path().trim_start_matches("./").to_string();
            // Instance root = everything before a trailing `/**`.
            let (root_pat, rest) = match pat.strip_suffix("/**") {
                Some(r) => (r.to_string(), "/.+"),
                None => (pat.clone(), ""),
            };
            let (root_re, caps) = pattern_to_regex(&root_pat)?;
            let re = Regex::new(&format!("^(?P<__root>{root_re}){rest}$"))?;
            out.push(ElementDefC {
                name: name.clone(),
                pattern: pat,
                re,
                captures: caps,
                limits: el.limits().cloned(),
            });
        }
        Ok(Elements { defs: out })
    }

    pub fn empty() -> Elements {
        Elements { defs: vec![] }
    }

    pub fn index_of(&self, name: &str) -> Option<usize> {
        self.defs.iter().position(|d| d.name == name)
    }

    pub fn match_path(&self, path: &str) -> Option<ElementMatch> {
        for (i, d) in self.defs.iter().enumerate() {
            if let Some(c) = d.re.captures(path) {
                let captures = d
                    .captures
                    .iter()
                    .filter_map(|n| c.name(n).map(|m| (n.clone(), m.as_str().to_string())))
                    .collect();
                let root = c
                    .name("__root")
                    .map(|m| m.as_str().to_string())
                    .unwrap_or_default();
                return Some(ElementMatch {
                    elem: i,
                    captures,
                    root,
                });
            }
        }
        None
    }
}

/// A target/source selector used in rules.
pub enum Selector {
    /// Any file inside the element's pattern, including files a nested element owns
    /// (a module file is also inside its app); optional captures that must equal the importer's.
    Element {
        same: Vec<String>,
        re: Regex,
        caps: Vec<String>,
    },
    /// Same element instance as the importer.
    SelfInstance,
    /// External package glob.
    Npm(GlobMatcher),
    /// Path glob.
    Path(GlobMatcher),
}

impl Selector {
    pub fn parse(s: &str, els: &Elements) -> Result<Selector> {
        if s == "self" {
            return Ok(Selector::SelfInstance);
        }
        if s.starts_with("node:") {
            return Ok(Selector::Npm(crate::scan::package_glob(s)?));
        }
        if let Some(g) = s.strip_prefix("npm:") {
            return Ok(Selector::Npm(crate::scan::package_glob(g)?));
        }
        let (name, caps) = match s.split_once(':') {
            Some((n, c)) => (n, Some(c)),
            None => (s, None),
        };
        if let Some(elem) = els.index_of(name) {
            let same = match caps {
                None => vec![],
                Some(c) => {
                    let c = c.trim_start_matches('{').trim_end_matches('}');
                    let v: Vec<String> = c.split(',').map(|x| x.trim().to_string()).collect();
                    for x in &v {
                        if !els.defs[elem].captures.contains(x) {
                            bail!("element `{name}` has no capture `{{{x}}}`");
                        }
                    }
                    v
                }
            };
            let d = &els.defs[elem];
            return Ok(Selector::Element {
                same,
                re: d.re.clone(),
                caps: d.captures.clone(),
            });
        }
        if s.contains('/') || s.contains('*') || s.contains('.') {
            return Ok(Selector::Path(crate::scan::glob(s)?));
        }
        bail!(
            "unknown element `{s}` (define it under `elements`, or use a path glob or `npm:` prefix)"
        )
    }

    /// Captures of `path` inside this element selector's pattern, if it is inside.
    fn inside(re: &Regex, caps: &[String], path: &str) -> Option<Vec<(String, String)>> {
        let c = re.captures(path)?;
        Some(
            caps.iter()
                .filter_map(|n| c.name(n).map(|m| (n.clone(), m.as_str().to_string())))
                .collect(),
        )
    }

    /// Is the target in the same instance of this selector's element as the importer?
    /// Files may always import their own instance (an app module may import its own app).
    pub fn own_instance(&self, path: &str, importer_path: &str) -> bool {
        match self {
            Selector::Element { re, caps, .. } => {
                matches!((Self::inside(re, caps, path), Self::inside(re, caps, importer_path)), (Some(a), Some(b)) if a == b)
            }
            _ => false,
        }
    }

    /// Does an internal target file match, given the importer?
    pub fn matches_file(
        &self,
        path: &str,
        importer_path: &str,
        target: Option<&ElementMatch>,
        importer: Option<&ElementMatch>,
    ) -> bool {
        match self {
            Selector::Element { same, re, caps, .. } => {
                let Some(t) = Self::inside(re, caps, path) else {
                    return false;
                };
                let imp = Self::inside(re, caps, importer_path);
                same.iter().all(|k| {
                    let tv = t.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
                    let iv = imp
                        .as_ref()
                        .and_then(|c| c.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str()))
                        .or_else(|| importer.and_then(|m| m.capture(k)));
                    iv.is_some() && iv == tv
                })
            }
            Selector::SelfInstance => match (target, importer) {
                (Some(t), Some(i)) => t.elem == i.elem && t.captures == i.captures,
                _ => false,
            },
            Selector::Npm(_) => false,
            Selector::Path(g) => g.is_match(path),
        }
    }

    pub fn matches_external(&self, pkg: &str) -> bool {
        matches!(self, Selector::Npm(g) if g.is_match(pkg))
    }

    /// Source-side match (no importer context).
    pub fn matches_source(&self, path: &str) -> bool {
        match self {
            Selector::Element { re, .. } => re.is_match(path),
            Selector::Path(g) => g.is_match(path),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Element;

    fn els(pairs: &[(&str, &str)]) -> Elements {
        let mut m = indexmap::IndexMap::new();
        for (k, v) in pairs {
            m.insert(k.to_string(), Element::Path(v.to_string()));
        }
        Elements::compile(&m).unwrap()
    }

    #[test]
    fn captures_and_root() {
        let e = els(&[("worker", "apps/{app}/src/workers/{name}/**")]);
        let m = e.match_path("apps/smtp/src/workers/email/send.ts").unwrap();
        assert_eq!(m.capture("app"), Some("smtp"));
        assert_eq!(m.capture("name"), Some("email"));
        assert_eq!(m.root, "apps/smtp/src/workers/email");
        assert!(e.match_path("apps/smtp/src/routers/x.ts").is_none());
    }

    #[test]
    fn double_star_middle() {
        let e = els(&[("ui", "packages/ui/src/**/components/**")]);
        assert!(
            e.match_path("packages/ui/src/a/b/components/Button.tsx")
                .is_some()
        );
        assert!(
            e.match_path("packages/ui/src/components/Button.tsx")
                .is_some()
        );
    }

    #[test]
    fn same_capture_selector() {
        let e = els(&[("worker", "src/workers/{name}/**")]);
        let s = Selector::parse("worker:{name}", &e).unwrap();
        let a = e.match_path("src/workers/a/x.ts");
        let b = e.match_path("src/workers/b/y.ts");
        let a2 = e.match_path("src/workers/a/z.ts");
        assert!(s.matches_file(
            "src/workers/a/z.ts",
            "src/workers/a/x.ts",
            a2.as_ref(),
            a.as_ref()
        ));
        assert!(!s.matches_file(
            "src/workers/b/y.ts",
            "src/workers/a/x.ts",
            b.as_ref(),
            a.as_ref()
        ));
    }

    #[test]
    fn element_selector_includes_nested_elements() {
        let e = els(&[
            ("module", "apps/{app}/src/modules/{m}/**"),
            ("app", "apps/{app}/**"),
        ]);
        let app = Selector::parse("app", &e).unwrap();
        let from = "apps/billing/src/modules/tax/x.ts";
        // A module file is inside its app.
        assert!(app.matches_source(from));
        // Another app's file matches `app`; the importer's own app is its own instance.
        let other = "apps/stripe/src/lib/errors.ts";
        assert!(app.matches_file(
            other,
            from,
            e.match_path(other).as_ref(),
            e.match_path(from).as_ref()
        ));
        assert!(!app.own_instance(other, from));
        assert!(app.own_instance("apps/billing/src/lib/env.ts", from));
    }
}
