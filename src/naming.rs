//! Ubiquitous language: split identifiers into terms and check them against the glossary.

use anyhow::Result;
use globset::GlobMatcher;
use rustc_hash::FxHashMap;

use crate::config::{Glossary, Severity};
use crate::finding::{Finding, Subgraph};
use crate::graph::Graph;

/// Split an identifier into words: `processJobQueue` -> [process, Job, Queue], `HTTPServer` -> [HTTP, Server].
pub fn split_words(ident: &str) -> Vec<(usize, usize)> {
    let b: Vec<char> = ident.chars().collect();
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    for i in 0..b.len() {
        let c = b[i];
        if !c.is_alphanumeric() {
            if let Some(s) = start.take() {
                out.push((s, i));
            }
            continue;
        }
        match start {
            None => start = Some(i),
            Some(s) => {
                let p = b[i - 1];
                let boundary = (p.is_lowercase() && c.is_uppercase())
                    || (p.is_alphabetic() && c.is_numeric())
                    || (p.is_numeric() && c.is_alphabetic())
                    || (p.is_uppercase()
                        && c.is_uppercase()
                        && b.get(i + 1).is_some_and(|n| n.is_lowercase()));
                if boundary {
                    out.push((s, i));
                    start = Some(i);
                }
            }
        }
    }
    if let Some(s) = start {
        out.push((s, b.len()));
    }
    out
}

pub fn singular(w: &str) -> String {
    let w = w.to_lowercase();
    if w.len() > 4 && w.ends_with("ies") {
        format!("{}y", &w[..w.len() - 3])
    } else if w.len() > 4
        && (w.ends_with("sses") || w.ends_with("xes") || w.ends_with("ches") || w.ends_with("shes"))
    {
        w[..w.len() - 2].to_string()
    } else if w.len() > 3
        && w.ends_with('s')
        && !w.ends_with("ss")
        && !w.ends_with("us")
        && !w.ends_with("is")
    {
        w[..w.len() - 1].to_string()
    } else {
        w
    }
}

/// Words of an identifier, normalized for comparison.
pub fn terms(ident: &str) -> Vec<String> {
    let chars: Vec<char> = ident.chars().collect();
    split_words(ident)
        .into_iter()
        .map(|(s, e)| singular(&chars[s..e].iter().collect::<String>()))
        .collect()
}

/// Replace word `from` with `to` in an identifier, keeping its casing style.
pub fn rename(ident: &str, from: &str, to: &str) -> String {
    let chars: Vec<char> = ident.chars().collect();
    let mut out = String::new();
    let mut last = 0;
    for (s, e) in split_words(ident) {
        out.extend(&chars[last..s]);
        let word: String = chars[s..e].iter().collect();
        if singular(&word) == singular(from) {
            let plural = word.to_lowercase() != singular(&word);
            let mut rep = to.to_string();
            if plural {
                rep.push('s');
            }
            let rep = if word.chars().all(|c| c.is_uppercase()) && word.len() > 1 {
                rep.to_uppercase()
            } else if word.chars().next().is_some_and(|c| c.is_uppercase()) {
                let mut cs = rep.chars();
                cs.next()
                    .map(|f| f.to_uppercase().collect::<String>() + cs.as_str())
                    .unwrap_or_default()
            } else {
                rep
            };
            out.push_str(&rep);
        } else {
            out.push_str(&word);
        }
        last = e;
    }
    out.extend(&chars[last..]);
    out
}

struct CompiledTerm<'a> {
    canonical: &'a str,
    means: Option<&'a String>,
    avoid: Vec<String>,
    scope: Vec<GlobMatcher>,
    except_paths: Vec<GlobMatcher>,
    except_idents: Vec<GlobMatcher>,
}

pub fn glossary(gl: &Glossary, g: &Graph) -> Result<Vec<Finding>> {
    if gl.severity == Severity::Off {
        return Ok(vec![]);
    }
    let glob = |s: &String| crate::scan::glob(s);
    let compiled: Vec<CompiledTerm> = gl
        .terms
        .iter()
        .map(|(k, t)| {
            Ok(CompiledTerm {
                canonical: k,
                means: t.means.as_ref(),
                avoid: t.avoid.iter().map(|a| singular(a)).collect(),
                scope: t.scope.iter().map(glob).collect::<Result<_, _>>()?,
                except_paths: t
                    .except
                    .as_ref()
                    .map(|e| e.paths.iter().map(glob).collect::<Result<_, _>>())
                    .transpose()?
                    .unwrap_or_default(),
                except_idents: t
                    .except
                    .as_ref()
                    .map(|e| e.identifiers.iter().map(glob).collect::<Result<_, _>>())
                    .transpose()?
                    .unwrap_or_default(),
            })
        })
        .collect::<Result<_>>()?;

    let mut out = Vec::new();
    for f in g.files.iter().filter(|f| !f.generated) {
        for t in &compiled {
            if !t.scope.is_empty() && !t.scope.iter().any(|m| m.is_match(&f.path)) {
                continue;
            }
            if t.except_paths.iter().any(|m| m.is_match(&f.path)) {
                continue;
            }
            // word -> (first line, col, identifiers)
            let mut hits: FxHashMap<&str, (u32, u32, Vec<String>)> = FxHashMap::default();
            for id in &f.idents {
                if t.except_idents.iter().any(|e| e.is_match(&id.name)) {
                    continue;
                }
                for w in terms(&id.name) {
                    if let Some(a) = t.avoid.iter().find(|a| **a == w) {
                        let e = hits.entry(a.as_str()).or_insert((id.line, id.col, vec![]));
                        if !e.2.contains(&id.name) {
                            e.2.push(id.name.clone());
                        }
                    }
                }
            }
            // File and folder names inside the package.
            let rel = match g.index.get(&f.path).and_then(|&i| g.package_of(i)) {
                Some(p) if !p.dir.is_empty() => f
                    .path
                    .strip_prefix(&p.dir)
                    .unwrap_or(&f.path)
                    .trim_start_matches('/'),
                _ => f.path.as_str(),
            };
            for seg in rel.split('/') {
                let seg = seg.split('.').next().unwrap_or(seg);
                for w in terms(seg) {
                    if let Some(a) = t.avoid.iter().find(|a| **a == w) {
                        let e = hits.entry(a.as_str()).or_insert((1, 1, vec![]));
                        let label = format!("path `{seg}`");
                        if !e.2.contains(&label) {
                            e.2.push(label);
                        }
                    }
                }
            }
            let mut words: Vec<_> = hits.into_iter().collect();
            words.sort_by_key(|(w, _)| *w);
            for (word, (line, col, ids)) in words {
                let shown: Vec<String> = ids.iter().take(4).cloned().collect();
                let more = if ids.len() > 4 {
                    format!(" (+{})", ids.len() - 4)
                } else {
                    String::new()
                };
                let example = ids
                    .iter()
                    .find(|s| !s.starts_with("path "))
                    .map(|s| format!(" e.g. `{}` → `{}`", s, rename(s, word, t.canonical)))
                    .unwrap_or_default();
                let mut sg = Subgraph::default();
                sg.bad_node("avoid", word).node("canon", t.canonical);
                sg.edge("avoid", "canon", Some("rename to".into()), true);
                out.push(
                    Finding::new("glossary", "glossary", gl.severity, &f.path, line, col,
                        format!("uses `{word}` for `{}`: {}{more}", t.canonical, shown.join(", ")), &[word, t.canonical])
                        .why_s(match t.means { Some(m) => format!("Glossary: `{}` = {m}", t.canonical), None => format!("The glossary names this concept `{}`.", t.canonical) })
                        .fix_s(format!("Use `{}`{example}. If it is a different concept, add an exception to the glossary.", t.canonical))
                        .graph(sg),
                );
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits() {
        assert_eq!(terms("processJobQueue"), vec!["process", "job", "queue"]);
        assert_eq!(terms("HTTPServer"), vec!["http", "server"]);
        assert_eq!(terms("job_runners"), vec!["job", "runner"]);
        assert_eq!(terms("Categories"), vec!["category"]);
    }

    #[test]
    fn renames() {
        assert_eq!(
            rename("processJobQueue", "job", "worker"),
            "processWorkerQueue"
        );
        assert_eq!(rename("JOBS_LIMIT", "job", "worker"), "WORKERS_LIMIT");
        assert_eq!(rename("jobs", "job", "worker"), "workers");
    }
}
