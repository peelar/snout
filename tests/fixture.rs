use std::process::Command;

fn run(args: &[&str]) -> (i32, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_snout"))
        .args(args)
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/basic"))
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

#[test]
fn basic_fixture_findings() {
    let (code, out) = run(&["sniff", "--format", "json", "--no-baseline"]);
    assert_eq!(code, 1);
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    let mut got: Vec<String> = v["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            format!(
                "{} {}",
                f["rule"].as_str().unwrap(),
                f["file"].as_str().unwrap()
            )
        })
        .collect();
    got.sort();
    let want = [
        "folders src/routers/utils",
        "folders src/utils",
        "glossary src/routers/utils/retry.ts",
        "infer/undeclared-dependency src/workers/billing/invoice.ts",
        "no-cycles src/workers/email/render.ts",
        "ui-primitive.limits.components src/ui/button/Button.tsx",
        "ui-primitive.limits.exportedComponents src/ui/button/Button.tsx",
        "workers-isolated src/workers/billing/invoice.ts",
        "workers-isolated src/workers/email/send.ts",
        "workers-live-in-workers src/routers/utils/retry.ts",
    ];
    assert_eq!(got, want, "\n{out}");
    assert_eq!(v["summary"]["suppressed"], 1);
}

#[test]
fn failing_rule_example_is_a_config_error() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("bad-example");
    std::fs::create_dir_all(dir.join("src/a")).unwrap();
    std::fs::write(dir.join("src/a/x.ts"), "export const x = 1;\n").unwrap();
    std::fs::write(
        dir.join("snout.jsonc"),
        r#"{ "elements": { "feature": "src/{name}/**" },
             "rules": [{ "id": "isolated", "kind": "imports", "from": "feature", "forbid": ["feature"],
                         "tests": [{ "file": "src/a/x.ts", "imports": "src/b/y.ts", "ok": true }] }] }"#,
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_snout"))
        .arg("sniff")
        .current_dir(&dir)
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{err}");
    assert!(
        err.contains("rule `isolated`: src/a/x.ts → src/b/y.ts should pass, but is flagged"),
        "{err}"
    );
}

#[test]
fn explain_renders_mermaid() {
    let (_, out) = run(&[
        "sniff",
        "--format",
        "json",
        "--no-baseline",
        "--rule",
        "no-cycles",
    ]);
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    let id = v["findings"][0]["id"].as_str().unwrap().to_string();
    let (code, md) = run(&["explain", &id]);
    assert_eq!(code, 0);
    assert!(md.contains("```mermaid\nflowchart LR"), "{md}");
    assert!(md.contains("closes cycle"));
}
