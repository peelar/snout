//! The finding record every rule produces. Its JSON shape is the tool's public contract.

use serde::{Deserialize, Serialize};
use xxhash_rust::xxh3::xxh3_64;

use crate::config::Severity;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Finding {
    /// Short id, stable across line moves: `SN-xxxxxx`.
    pub id: String,
    /// Rule id (`workers-isolated`) or inferred rule (`infer/importer-locality`).
    pub rule: String,
    pub kind: String,
    pub severity: Severity,
    pub file: String,
    pub line: u32,
    pub col: u32,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
    /// Numbers backing the finding, e.g. "0 of 212 worker files import another worker".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence: Option<String>,
    /// Other files involved (the import target, cycle members). Used by `--diff`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub related: Vec<String>,
    pub fingerprint: String,
    /// Smallest piece of the graph that shows the problem.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub graph: Option<Subgraph>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Subgraph {
    pub nodes: Vec<SNode>,
    pub edges: Vec<SEdge>,
    /// Group label -> member node ids, rendered as clusters.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<SGroup>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SNode {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bad: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub round: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SEdge {
    pub from: String,
    pub to: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bad: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dashed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SGroup {
    pub label: String,
    pub members: Vec<String>,
}

impl Subgraph {
    pub fn node(&mut self, id: &str, label: &str) -> &mut Self {
        if !self.nodes.iter().any(|n| n.id == id) {
            self.nodes.push(SNode {
                id: id.into(),
                label: label.into(),
                bad: false,
                round: false,
            });
        }
        self
    }
    pub fn bad_node(&mut self, id: &str, label: &str) -> &mut Self {
        self.node(id, label);
        if let Some(n) = self.nodes.iter_mut().find(|n| n.id == id) {
            n.bad = true;
        }
        self
    }
    pub fn edge(&mut self, from: &str, to: &str, label: Option<String>, bad: bool) -> &mut Self {
        self.edges.push(SEdge {
            from: from.into(),
            to: to.into(),
            label,
            bad,
            dashed: bad,
        });
        self
    }
    pub fn group(&mut self, label: &str, members: Vec<String>) -> &mut Self {
        self.groups.push(SGroup {
            label: label.into(),
            members,
        });
        self
    }
}

pub fn fingerprint(parts: &[&str]) -> String {
    let joined = parts.join("\u{1f}");
    format!("{:016x}", xxh3_64(joined.as_bytes()))
}

impl Finding {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        rule: &str,
        kind: &str,
        severity: Severity,
        file: &str,
        line: u32,
        col: u32,
        message: String,
        key: &[&str],
    ) -> Finding {
        let mut parts = vec![rule, file];
        parts.extend_from_slice(key);
        let fp = fingerprint(&parts);
        Finding {
            id: format!("SN-{}", &fp[..6]),
            rule: rule.into(),
            kind: kind.into(),
            severity,
            file: file.into(),
            line,
            col,
            message,
            why: None,
            fix: None,
            evidence: None,
            related: vec![],
            fingerprint: fp,
            graph: None,
        }
    }
    pub fn why(mut self, w: Option<&String>) -> Self {
        self.why = w.cloned();
        self
    }
    pub fn fix(mut self, f: Option<&String>) -> Self {
        self.fix = f.cloned();
        self
    }
    pub fn fix_s(mut self, f: impl Into<String>) -> Self {
        self.fix = Some(f.into());
        self
    }
    pub fn why_s(mut self, w: impl Into<String>) -> Self {
        self.why = Some(w.into());
        self
    }
    pub fn evidence(mut self, e: impl Into<String>) -> Self {
        self.evidence = Some(e.into());
        self
    }
    pub fn related(mut self, r: Vec<String>) -> Self {
        self.related = r;
        self
    }
    /// Fingerprint from content instead of paths, so moving files does not resurface the finding.
    pub fn stable_key(mut self, parts: &[&str]) -> Self {
        self.fingerprint = fingerprint(parts);
        self.id = format!("SN-{}", &self.fingerprint[..6]);
        self
    }

    pub fn graph(mut self, g: Subgraph) -> Self {
        self.graph = Some(g);
        self
    }
}
