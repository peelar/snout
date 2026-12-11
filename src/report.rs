//! Output formats: pretty (humans), agent (compact, no color), json, and two for CI:
//! github (annotations on the pull request diff) and sarif (code scanning).

use std::io::IsTerminal;

use crate::config::Severity;
use crate::finding::Finding;

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Format {
    Pretty,
    Agent,
    Json,
    /// GitHub Actions workflow commands: each finding becomes an annotation on the diff.
    Github,
    /// SARIF 2.1.0, for GitHub code scanning and other viewers.
    Sarif,
}

pub struct Summary {
    pub files: usize,
    pub baselined: usize,
    pub suppressed: usize,
    pub filtered_out: usize,
    pub ms: u128,
    /// Where the project sits inside its git repository (`apps/web/`, or empty at the top).
    /// CI formats report paths from the repository root.
    pub repo_prefix: String,
}

pub fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else {
        format!("{n} {word}s")
    }
}

fn sev_word(s: Severity) -> &'static str {
    match s {
        Severity::Error => "error",
        Severity::Warn => "warn",
        Severity::Off => "off",
    }
}

pub fn render(findings: &[Finding], fmt: Format, sum: &Summary, limit: Option<usize>) -> String {
    match fmt {
        Format::Json => serde_json::to_string_pretty(&serde_json::json!({
            "findings": &findings[..limit.unwrap_or(usize::MAX).min(findings.len())],
            "total": findings.len(),
            "summary": {
                "errors": findings.iter().filter(|f| f.severity == Severity::Error).count(),
                "warnings": findings.iter().filter(|f| f.severity == Severity::Warn).count(),
                "files": sum.files,
                "baselined": sum.baselined,
                "suppressed": sum.suppressed,
                "outsideDiff": sum.filtered_out,
                "ms": sum.ms,
            }
        }))
        .unwrap(),
        Format::Github => github(findings, sum, limit),
        Format::Sarif => sarif(findings, sum, limit),
        Format::Pretty | Format::Agent => text(
            findings,
            fmt == Format::Pretty && std::io::stdout().is_terminal(),
            sum,
            limit,
            fmt,
        ),
    }
}

/// Errors first, then by place: the order a reader should take them in.
fn in_reading_order(findings: &[Finding]) -> Vec<&Finding> {
    let mut sorted: Vec<&Finding> = findings.iter().collect();
    sorted.sort_by(|a, b| {
        (a.severity != Severity::Error, &a.file, a.line).cmp(&(
            b.severity != Severity::Error,
            &b.file,
            b.line,
        ))
    });
    sorted
}

fn counts(findings: &[Finding]) -> String {
    let errors = findings
        .iter()
        .filter(|f| f.severity == Severity::Error)
        .count();
    format!(
        "{}, {}",
        plural(errors, "error"),
        plural(findings.len() - errors, "warning")
    )
}

/// One `::error file=…,line=…::message` line per finding, then the totals.
/// https://docs.github.com/en/actions/reference/workflow-commands-for-github-actions
fn github(findings: &[Finding], sum: &Summary, limit: Option<usize>) -> String {
    let data = |s: &str| {
        s.replace('%', "%25")
            .replace('\r', "%0D")
            .replace('\n', "%0A")
    };
    let property = |s: &str| data(s).replace(':', "%3A").replace(',', "%2C");
    let sorted = in_reading_order(findings);
    let shown = limit.unwrap_or(usize::MAX).min(sorted.len());
    let mut s = String::new();
    for f in &sorted[..shown] {
        let level = match f.severity {
            Severity::Error => "error",
            _ => "warning",
        };
        let mut body = f.message.clone();
        for (label, text) in [("Why", &f.why), ("Fix", &f.fix)] {
            if let Some(text) = text {
                body.push_str(&format!("\n{label}: {text}"));
            }
        }
        let mut place = format!(
            "file={}",
            property(&format!("{}{}", sum.repo_prefix, f.file))
        );
        if f.line > 0 {
            place.push_str(&format!(",line={},col={}", f.line, f.col.max(1)));
        }
        s.push_str(&format!(
            "::{level} {place},title={}::{}\n",
            property(&f.rule),
            data(&body)
        ));
    }
    s.push_str(&format!(
        "snout: {} · {}\n",
        counts(findings),
        plural(sum.files, "file")
    ));
    s
}

/// https://docs.oasis-open.org/sarif/sarif/v2.1.0/sarif-v2.1.0.html
fn sarif(findings: &[Finding], sum: &Summary, limit: Option<usize>) -> String {
    use serde_json::json;
    let sorted = in_reading_order(findings);
    let shown = limit.unwrap_or(usize::MAX).min(sorted.len());
    let location = |file: &str, line: u32, col: u32| {
        let mut physical = json!({
            "artifactLocation": { "uri": format!("{}{file}", sum.repo_prefix) }
        });
        if line > 0 {
            physical["region"] = json!({ "startLine": line, "startColumn": col.max(1) });
        }
        json!({ "physicalLocation": physical })
    };
    let mut rules: Vec<serde_json::Value> = Vec::new();
    let mut rule_ids: Vec<&str> = Vec::new();
    let mut results = Vec::new();
    for f in &sorted[..shown] {
        if !rule_ids.contains(&f.rule.as_str()) {
            rule_ids.push(&f.rule);
            let mut rule = json!({ "id": f.rule, "properties": { "kind": f.kind } });
            if let Some(why) = &f.why {
                rule["shortDescription"] = json!({ "text": why });
            }
            rules.push(rule);
        }
        let mut text = f.message.clone();
        if let Some(fix) = &f.fix {
            text.push_str(&format!("\nFix: {fix}"));
        }
        let mut result = json!({
            "ruleId": f.rule,
            "level": match f.severity { Severity::Error => "error", _ => "warning" },
            "message": { "text": text },
            "locations": [location(&f.file, f.line, f.col)],
            "partialFingerprints": { "snout/v1": f.fingerprint },
            "properties": { "id": f.id },
        });
        if !f.related.is_empty() {
            result["relatedLocations"] = f
                .related
                .iter()
                .map(|r| location(r, 0, 0))
                .collect::<Vec<_>>()
                .into();
        }
        results.push(result);
    }
    serde_json::to_string_pretty(&json!({
        "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
        "version": "2.1.0",
        "runs": [{
            "tool": { "driver": {
                "name": "snout",
                "version": env!("CARGO_PKG_VERSION"),
                "informationUri": env!("CARGO_PKG_REPOSITORY"),
                "rules": rules,
            } },
            "results": results,
        }]
    }))
    .unwrap()
}

fn text(
    findings: &[Finding],
    color: bool,
    sum: &Summary,
    limit: Option<usize>,
    fmt: Format,
) -> String {
    let (red, yel, dim, bold, rst) = if color {
        ("\x1b[31m", "\x1b[33m", "\x1b[2m", "\x1b[1m", "\x1b[0m")
    } else {
        ("", "", "", "", "")
    };
    let sorted = in_reading_order(findings);
    let shown = limit.unwrap_or(usize::MAX).min(sorted.len());
    let mut s = String::new();
    for f in &sorted[..shown] {
        let (mark, c) = match f.severity {
            Severity::Error => ("✖", red),
            _ => ("⚠", yel),
        };
        let loc = if f.line == 0 {
            f.file.clone()
        } else {
            format!("{}:{}", f.file, f.line)
        };
        if fmt == Format::Agent {
            s.push_str(&format!(
                "{} {} {} [{}]\n",
                sev_word(f.severity),
                f.rule,
                loc,
                f.id
            ));
        } else {
            s.push_str(&format!(
                "{c}{mark} {bold}{}{rst}  {loc}  {dim}{}{rst}\n",
                f.rule, f.id
            ));
        }
        s.push_str(&format!("  {}\n", f.message));
        if let Some(e) = &f.evidence {
            s.push_str(&format!("  {dim}evidence:{rst} {e}\n"));
        }
        if let Some(w) = &f.why {
            s.push_str(&format!("  {dim}why:{rst} {w}\n"));
        }
        if let Some(x) = &f.fix {
            s.push_str(&format!("  {dim}fix:{rst} {x}\n"));
        }
        s.push('\n');
    }
    if shown < sorted.len() {
        s.push_str(&format!(
            "… {} more (use --limit or --format json)\n\n",
            sorted.len() - shown
        ));
    }
    let mut extra = Vec::new();
    if sum.baselined > 0 {
        extra.push(format!("{} baselined", sum.baselined));
    }
    if sum.suppressed > 0 {
        extra.push(format!("{} suppressed", sum.suppressed));
    }
    if sum.filtered_out > 0 {
        extra.push(format!("{} in other files", sum.filtered_out));
    }
    let extra = if extra.is_empty() {
        String::new()
    } else {
        format!(" ({})", extra.join(", "))
    };
    let head = if findings.is_empty() {
        format!("{bold}✓ no architecture findings{rst}")
    } else {
        format!("{bold}{}{rst}", counts(findings))
    };
    s.push_str(&format!(
        "{head}{extra} · {} files · {} ms\n",
        sum.files, sum.ms
    ));
    if findings.iter().any(|f| f.graph.is_some()) {
        s.push_str(&format!(
            "{dim}Diagram for a finding: snout explain <id>{rst}\n"
        ));
    }
    s
}
