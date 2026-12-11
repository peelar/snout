//! Render a finding's subgraph as Mermaid, Graphviz DOT, JSON or Markdown.

use crate::finding::{Finding, Subgraph};

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum DiagramFormat {
    /// Markdown with a ```mermaid block, ready to paste into a PR.
    Md,
    Mermaid,
    Dot,
    Json,
}

fn mm_text(s: &str) -> String {
    let t = s
        .replace('"', "#quot;")
        .replace('<', "#lt;")
        .replace('>', "#gt;")
        .replace('`', "'")
        .replace('\n', " ");
    // Mermaid parses labels as Markdown: a leading `+ `, `- `, `* ` or `1. ` becomes a list.
    match t.chars().next() {
        Some('+') => format!("#43;{}", &t[1..]),
        Some('-') => format!("#45;{}", &t[1..]),
        Some('*') => format!("#42;{}", &t[1..]),
        Some(c) if c.is_ascii_digit() && t.contains(". ") => format!("#{};{}", c as u32, &t[1..]),
        _ => t,
    }
}

fn safe_id(s: &str) -> String {
    let id: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if id.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        format!("n{id}")
    } else {
        id
    }
}

pub fn mermaid(g: &Subgraph) -> String {
    let dir = g.direction.as_deref().unwrap_or("LR");
    let mut s = format!("flowchart {dir}\n");
    let mut placed = std::collections::HashSet::new();
    let node_decl = |id: &str, g: &Subgraph| -> String {
        let n = g.nodes.iter().find(|n| n.id == id);
        let label = n.map(|n| n.label.as_str()).unwrap_or(id);
        if n.is_some_and(|n| n.round) {
            format!("{}((\"{}\"))", safe_id(id), mm_text(label))
        } else {
            format!("{}[\"{}\"]", safe_id(id), mm_text(label))
        }
    };
    for (gi, grp) in g.groups.iter().enumerate() {
        s.push_str(&format!("  subgraph g{gi}[\"{}\"]\n", mm_text(&grp.label)));
        for m in &grp.members {
            if placed.insert(m.clone()) {
                s.push_str(&format!("    {}\n", node_decl(m, g)));
            }
        }
        s.push_str("  end\n");
    }
    for n in &g.nodes {
        if placed.insert(n.id.clone()) {
            s.push_str(&format!("  {}\n", node_decl(&n.id, g)));
        }
    }
    let mut bad_links = Vec::new();
    for (k, e) in g.edges.iter().enumerate() {
        let arrow = if e.dashed { "-.->" } else { "-->" };
        match &e.label {
            Some(l) => s.push_str(&format!(
                "  {} {arrow}|\"{}\"| {}\n",
                safe_id(&e.from),
                mm_text(l),
                safe_id(&e.to)
            )),
            None => s.push_str(&format!(
                "  {} {arrow} {}\n",
                safe_id(&e.from),
                safe_id(&e.to)
            )),
        }
        if e.bad {
            bad_links.push(k.to_string());
        }
    }
    let bad_nodes: Vec<String> = g
        .nodes
        .iter()
        .filter(|n| n.bad)
        .map(|n| safe_id(&n.id))
        .collect();
    if !bad_nodes.is_empty() {
        s.push_str("  classDef bad stroke:#d33,stroke-width:2px,color:#d33\n");
        s.push_str(&format!("  class {} bad\n", bad_nodes.join(",")));
    }
    if !bad_links.is_empty() {
        s.push_str(&format!(
            "  linkStyle {} stroke:#d33,stroke-width:2px\n",
            bad_links.join(",")
        ));
    }
    s
}

fn dot_text(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

pub fn dot(g: &Subgraph) -> String {
    let dir = g.direction.as_deref().unwrap_or("LR");
    let mut s = format!(
        "digraph snout {{\n  rankdir={dir};\n  node [shape=box, fontname=\"Helvetica\"];\n"
    );
    let mut placed = std::collections::HashSet::new();
    let decl = |id: &str| -> String {
        let n = g.nodes.iter().find(|n| n.id == id);
        let label = n.map(|n| n.label.as_str()).unwrap_or(id);
        let mut attrs = format!("label=\"{}\"", dot_text(label));
        if n.is_some_and(|n| n.bad) {
            attrs.push_str(", color=\"#d33\", fontcolor=\"#d33\", penwidth=2");
        }
        if n.is_some_and(|n| n.round) {
            attrs.push_str(", shape=ellipse");
        }
        format!("\"{}\" [{attrs}];", dot_text(id))
    };
    for (gi, grp) in g.groups.iter().enumerate() {
        s.push_str(&format!(
            "  subgraph cluster_{gi} {{\n    label=\"{}\";\n",
            dot_text(&grp.label)
        ));
        for m in &grp.members {
            if placed.insert(m.clone()) {
                s.push_str(&format!("    {}\n", decl(m)));
            }
        }
        s.push_str("  }\n");
    }
    for n in &g.nodes {
        if placed.insert(n.id.clone()) {
            s.push_str(&format!("  {}\n", decl(&n.id)));
        }
    }
    for e in &g.edges {
        let mut attrs = Vec::new();
        if let Some(l) = &e.label {
            attrs.push(format!("label=\"{}\"", dot_text(l)));
        }
        if e.bad {
            attrs.push("color=\"#d33\", fontcolor=\"#d33\", penwidth=2".into());
        }
        if e.dashed {
            attrs.push("style=dashed".into());
        }
        s.push_str(&format!(
            "  \"{}\" -> \"{}\" [{}];\n",
            dot_text(&e.from),
            dot_text(&e.to),
            attrs.join(", ")
        ));
    }
    s.push_str("}\n");
    s
}

pub fn markdown(f: &Finding) -> String {
    let mut s = format!(
        "**`{}`** in `{}`{}\n\n{}\n",
        f.rule,
        f.file,
        if f.line > 0 {
            format!(":{}", f.line)
        } else {
            String::new()
        },
        f.message
    );
    if let Some(g) = &f.graph {
        s.push_str(&format!("\n```mermaid\n{}```\n", mermaid(g)));
    }
    if let Some(e) = &f.evidence {
        s.push_str(&format!("\n- **Evidence:** {e}"));
    }
    if let Some(w) = &f.why {
        s.push_str(&format!("\n- **Why:** {w}"));
    }
    if let Some(x) = &f.fix {
        s.push_str(&format!("\n- **Fix:** {x}"));
    }
    s.push('\n');
    s
}

pub fn render(f: &Finding, fmt: DiagramFormat) -> String {
    let empty = Subgraph::default();
    let g = f.graph.as_ref().unwrap_or(&empty);
    match fmt {
        DiagramFormat::Md => markdown(f),
        DiagramFormat::Mermaid => mermaid(g),
        DiagramFormat::Dot => dot(g),
        DiagramFormat::Json => serde_json::to_string_pretty(f).unwrap(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_paths_with_brackets_and_quotes() {
        let mut g = Subgraph::default();
        g.bad_node("a", "app/[id]/page.tsx")
            .node("b", "(group)/\"x\"");
        g.edge("a", "b", Some("✖ <bad>".into()), true);
        g.group("app/(shop)", vec!["a".into()]);
        let m = mermaid(&g);
        assert!(m.contains("a[\"app/[id]/page.tsx\"]"));
        assert!(m.contains("#quot;x#quot;"));
        assert!(m.contains("#lt;bad#gt;"));
        assert!(m.contains("linkStyle 0 "));
        let mut g2 = Subgraph::default();
        g2.node("a", "a").node("b", "b");
        g2.edge("a", "b", Some("+ new `x`".into()), false);
        let m2 = mermaid(&g2);
        assert!(m2.contains("#43; new 'x'"), "{m2}");
    }
}
