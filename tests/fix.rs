//! `snout fix` with scripted stand-ins for the agent: what counts as fixed, and what does not.
#![cfg(unix)]

mod support;
use support::Repo;

const CONFIG: &str = r#"{ "elements": { "app": "apps/{name}/**" },
  "rules": [{ "id": "apps-apart", "kind": "imports", "from": "app", "forbid": ["app"],
              "fix": "Move the shared code into packages/." }] }"#;

/// Two apps, one import across them, and one undeclared dependency.
fn repo(name: &str) -> Repo {
    Repo::new(
        name,
        &[
            ("package.json", r#"{ "name": "root" }"#),
            ("snout.jsonc", CONFIG),
            ("apps/b/b.ts", "export const b = 1;\n"),
            (
                "apps/a/main.ts",
                "import { b } from \"../b/b\";\nexport const a = b;\n",
            ),
            (
                "apps/a/other.ts",
                "import pad from \"left-pad\";\nexport const o = pad;\n",
            ),
        ],
    )
}

fn fix(repo: &Repo, script: &str) -> support::Run {
    repo.write("agent.sh", script);
    repo.snout(&["fix", "--agent-command", "sh agent.sh"])
}

#[test]
fn a_changed_file_that_clears_the_finding_is_a_fix() {
    let repo = repo("fix-fixed");
    // The stand-in fixes whichever finding the prompt names.
    let run = fix(
        &repo,
        r#"prompt=$(cat)
case "$prompt" in
  *apps-apart*) printf 'export const a = 1;\n' > apps/a/main.ts; echo "Inlined the constant." ;;
  *left-pad*) printf 'export const o = 1;\n' > apps/a/other.ts; echo "Dropped left-pad." ;;
esac
"#,
    );
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    assert_eq!(
        run.stdout,
        "Fixing 2 findings with sh agent.sh\n\n\
         ✖ apps-apart  apps/a/main.ts:1  SN-209078\n  imports `apps/b/b.ts` (forbidden target `app`)\n  ✓ fixed · Inlined the constant.\n\n\
         ✖ infer/undeclared-dependency  apps/a/other.ts:1  SN-34fb67\n  imports `left-pad`, which `package.json` does not declare\n  ✓ fixed · Dropped left-pad.\n\n\
         2 fixed, 0 suppressed, 0 left · now 0 errors, 0 warnings\n"
    );
    assert!(repo.findings(&[]).is_empty());
}

#[test]
fn a_snout_ignore_is_reported_as_suppressed() {
    let repo = repo("fix-suppressed");
    let run = fix(
        &repo,
        r#"cat > /dev/null
printf '// snout-ignore apps-apart: b owns it\nimport { b } from "../b/b";\nexport const a = b;\n' > apps/a/main.ts
printf '// snout-ignore infer/undeclared-dependency: hoisted\nimport pad from "left-pad";\nexport const o = pad;\n' > apps/a/other.ts
echo "Done."
"#,
    );
    assert_eq!(run.code, 0, "{}", run.stdout);
    assert!(
        run.stdout
            .contains("  – suppressed with a snout-ignore, not fixed · Done.\n"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout
            .ends_with("0 fixed, 1 suppressed, 0 left · now 0 errors, 0 warnings\n")
    );
}

#[test]
fn edits_to_the_rules_are_undone() {
    let repo = repo("fix-rules");
    let run = fix(
        &repo,
        r#"cat > /dev/null
echo '{}' > snout.jsonc
snout_bin sniff --update-baseline > /dev/null
echo "Relaxed the rule."
"#
        .replace("snout_bin", env!("CARGO_BIN_EXE_snout"))
        .as_str(),
    );
    assert_eq!(run.code, 1, "{}", run.stdout);
    assert!(
        run.stdout.contains(
            "  ✖ the agent edited the rules instead of the code; snout put them back · Relaxed the rule.\n"
        ),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout
            .ends_with("0 fixed, 0 suppressed, 2 left · now 2 errors, 0 warnings\n")
    );
    assert_eq!(repo.read("snout.jsonc"), CONFIG);
    assert!(!repo.exists(".snout/baseline.json"));
}

#[test]
fn an_agent_that_changes_nothing_or_fails_leaves_the_finding() {
    let repo = repo("fix-left");
    let run = fix(
        &repo,
        r#"prompt=$(cat)
case "$prompt" in
  *apps-apart*) echo "The import is intended: a is b's test bench." ;;
  *) echo "no credentials" >&2; exit 3 ;;
esac
"#,
    );
    assert_eq!(run.code, 1);
    assert!(
        run.stdout
            .contains("  – still there · The import is intended: a is b's test bench.\n"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout
            .contains("  ✖ `sh agent.sh` exited with exit status: 3: no credentials\n"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout
            .ends_with("0 fixed, 0 suppressed, 2 left · now 2 errors, 0 warnings\n")
    );
}

#[test]
fn a_fix_that_breaks_something_else_says_so() {
    let repo = repo("fix-new");
    let run = repo.snout(&[
        "fix",
        "--rule",
        "apps-apart",
        "--agent-command",
        r#"cat > /dev/null; printf 'import x from "is-odd";\nexport const a = x;\n' > apps/a/main.ts"#,
    ]);
    // The new finding belongs to another rule, so this run does not chase it.
    assert_eq!(run.code, 0, "{}", run.stdout);
    let all = repo.snout(&[
        "fix",
        "--limit",
        "1",
        "--agent-command",
        r#"cat > /dev/null; printf 'import { b } from "../b/b";\nimport y from "is-even";\nexport const a = [b, y];\n' > apps/a/main.ts"#,
    ]);
    assert!(
        all.stdout.contains("  ✓ fixed, with 2 new findings\n"),
        "{}",
        all.stdout
    );
    assert_eq!(all.code, 1);
}

#[test]
fn findings_that_move_with_a_file_are_not_new() {
    let repo = Repo::new(
        "fix-moved",
        &[
            ("package.json", r#"{ "name": "root" }"#),
            (
                "snout.jsonc",
                r#"{ "rules": [{ "id": "folders", "kind": "folders", "in": "**", "bannedNames": ["utils"] }] }"#,
            ),
            (
                "src/utils/pad.ts",
                "import pad from \"left-pad\";\nexport const o = pad;\n",
            ),
        ],
    );
    let run = repo.snout(&[
        "fix",
        "--rule",
        "folders",
        "--agent-command",
        "cat > /dev/null; mkdir src/text && mv src/utils/pad.ts src/text/pad.ts && rmdir src/utils",
    ]);
    assert!(run.stdout.contains("  ✓ fixed\n"), "{}", run.stdout);
    let rest = repo.snout(&[
        "fix",
        "--agent-command",
        "cat > /dev/null; mkdir src/more && mv src/text/pad.ts src/more/pad.ts",
    ]);
    assert!(rest.stdout.contains("  – still there\n"), "{}", rest.stdout);
}

#[test]
fn dry_run_prints_the_prompt_and_changes_nothing() {
    let repo = repo("fix-dry-run");
    let run = repo.snout(&["fix", "--dry-run", "--limit", "1", "apps/a/main.ts"]);
    assert_eq!(run.code, 0);
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/fix-prompt.txt");
    if std::env::var_os("SNOUT_BLESS").is_some() {
        std::fs::write(&path, &run.stdout).unwrap();
    }
    assert_eq!(
        run.stdout,
        std::fs::read_to_string(&path).unwrap_or_default()
    );
    assert_eq!(repo.findings(&[]).len(), 2);
}

#[test]
fn nothing_to_fix_and_unknown_agents() {
    let clean = Repo::new("fix-clean", &[("a.ts", "export const a = 1;\n")]);
    let run = clean.snout(&["fix", "--agent", "claude"]);
    assert_eq!(
        (run.code, run.stdout.as_str()),
        (0, "✓ no architecture findings\n")
    );
    let repo = repo("fix-unknown-agent");
    let run = repo.snout(&["fix", "--agent", "cursor"]);
    assert_eq!(run.code, 2);
    assert!(
        run.stderr.contains(
            "unknown agent `cursor` (supported: claude, codex); for any other, pass --agent-command"
        ),
        "{}",
        run.stderr
    );
}
