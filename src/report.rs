//! Output formats: pretty (humans), agent (compact, no color), json.

use std::io::IsTerminal;

use crate::config::Severity;
use crate::finding::Finding;

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Format {
    Pretty,
    Agent,
    Json,
}

pub struct Summary {
    pub files: usize,
    pub baselined: usize,
    pub suppressed: usize,
    pub filtered_out: usize,
    pub ms: u128,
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
        Format::Pretty | Format::Agent => text(
            findings,
            fmt == Format::Pretty && std::io::stdout().is_terminal(),
            sum,
            limit,
            fmt,
        ),
    }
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
    let mut sorted: Vec<&Finding> = findings.iter().collect();
    sorted.sort_by(|a, b| {
        (a.severity != Severity::Error, &a.file, a.line).cmp(&(
            b.severity != Severity::Error,
            &b.file,
            b.line,
        ))
    });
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
    let errors = findings
        .iter()
        .filter(|f| f.severity == Severity::Error)
        .count();
    let warns = findings.len() - errors;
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
    let head = if errors + warns == 0 {
        format!("{bold}✓ no architecture findings{rst}")
    } else {
        format!(
            "{bold}{}, {}{rst}",
            plural(errors, "error"),
            plural(warns, "warning")
        )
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
