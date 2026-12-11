//! The command line as users and agents meet it: output formats, scoping, baseline, init, hooks.

mod support;
use support::Repo;

const MESSY: &str = "examples/messy";

/// Compare with a file under tests/golden; `SNOUT_BLESS=1 cargo test` rewrites it.
fn assert_golden(name: &str, got: &str) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name);
    if std::env::var_os("SNOUT_BLESS").is_some() {
        std::fs::write(&path, got).unwrap();
    }
    let want = std::fs::read_to_string(&path).unwrap_or_default();
    assert_eq!(got, want, "differs from tests/golden/{name}");
}

/// The run time is the only part of the output that changes between runs.
fn without_timing(out: &str) -> String {
    let re = regex::Regex::new(r"\d+ ms").unwrap();
    re.replace_all(out, "N ms").into_owned()
}

#[test]
fn the_example_finds_its_nine_problems() {
    let repo = Repo::copy_of("cli-messy", MESSY);
    let run = repo.snout(&["sniff", "--format", "json"]);
    assert_eq!(run.code, 1);
    let v = run.json();
    assert_eq!(v["summary"]["errors"], 7);
    assert_eq!(v["summary"]["warnings"], 2);
    assert_eq!(
        support::lines(&v),
        [
            "apps-independent apps/player/src/modules/playback/episode-length.ts:1 error",
            "errors-entrypoint apps/player/src/modules/episodes/helpers/slug.ts:1 error",
            "infer/duplicate-code apps/player/src/modules/episodes/helpers/slug.ts:8 warn",
            "infer/new-element-edge apps/player/src/modules/episodes/episode.ts:1 error",
            "infer/new-element-edge apps/player/src/modules/search/search.ts:1 warn",
            "infer/undeclared-dependency apps/player/src/modules/episodes/helpers/slug.ts:2 error",
            "no-cycles apps/player/src/modules/episodes/episode-format.ts:1 error",
            "no-junk-drawers apps/player/src/modules/episodes/helpers:0 error",
            "packages-never-import-apps packages/audio/src/skip.ts:1 error",
        ]
    );
}

#[test]
fn agent_and_pretty_output() {
    let repo = Repo::copy_of("cli-messy-formats", MESSY);
    let agent = repo.snout(&["sniff", "--format", "agent"]);
    assert_golden("messy.agent.txt", &without_timing(&agent.stdout));
    // Not a terminal: pretty output carries no color codes.
    let pretty = repo.snout(&["sniff"]);
    assert_golden("messy.pretty.txt", &without_timing(&pretty.stdout));
}

#[test]
fn github_and_sarif_output_for_ci() {
    let repo = Repo::copy_of("cli-messy-ci", MESSY);
    repo.commit_all("base");
    let github = repo.snout(&["sniff", "--format", "github"]);
    assert_eq!(github.code, 1);
    assert_golden("messy.github.txt", &github.stdout);
    let sarif = repo.snout(&["sniff", "--format", "sarif"]);
    assert_eq!(sarif.code, 1);
    assert_golden("messy.sarif.json", &(sarif.stdout.clone() + "\n"));
    let v = sarif.json();
    assert_eq!(v["runs"][0]["results"].as_array().unwrap().len(), 9);
}

#[test]
fn ci_formats_report_paths_from_the_repository_root() {
    let repo = Repo::new(
        "cli-ci-prefix",
        &[
            ("README.md", "a repo with the project in a subfolder\n"),
            ("web/package.json", r#"{ "name": "web" }"#),
            (
                "web/snout.jsonc",
                r#"{ "rules": [{ "id": "folders", "kind": "folders", "in": "**", "bannedNames": ["utils"] }] }"#,
            ),
            (
                "web/src/utils/a,b.ts",
                "import x from \"left-pad\";\nexport const a = x;\n",
            ),
        ],
    );
    repo.commit_all("base");
    let run = repo.snout(&["-C", "web", "sniff", "--format", "github"]);
    assert_eq!(
        run.stdout,
        "::error file=web/src/utils,title=folders::folder name `utils` says nothing about what it holds%0AFix: Move each file next to the code that uses it, or name the folder after its domain.\n\
         ::error file=web/src/utils/a%2Cb.ts,line=1,col=15,title=infer/undeclared-dependency::imports `left-pad`, which `package.json` does not declare%0AWhy: An undeclared dependency works only by accident (hoisting or workspace links) and breaks when installs change.%0AFix: Add `left-pad` to `package.json`, or import what you need from a declared dependency.\n\
         snout: 2 errors, 0 warnings · 1 file\n"
    );
    let sarif = repo
        .snout(&["-C", "web", "sniff", "--format", "sarif"])
        .json();
    assert_eq!(
        sarif["runs"][0]["results"][1]["locations"][0]["physicalLocation"],
        serde_json::json!({
            "artifactLocation": { "uri": "web/src/utils/a,b.ts" },
            "region": { "startLine": 1, "startColumn": 15 }
        })
    );
}

#[test]
fn finding_json_is_a_stable_contract() {
    let repo = Repo::copy_of("cli-messy-json", MESSY);
    let v = repo
        .snout(&["sniff", "--format", "json", "--rule", "apps-independent"])
        .json();
    assert_golden(
        "messy.finding.json",
        &(serde_json::to_string_pretty(&v["findings"][0]).unwrap() + "\n"),
    );
}

#[test]
fn explain_draws_the_finding() {
    let repo = Repo::copy_of("cli-messy-explain", MESSY);
    let run = repo.snout(&["explain", "SN-016112"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_golden("messy.explain.md", &run.stdout);
    let by_file = repo.snout(&["explain", "packages/audio/src/skip.ts"]);
    assert!(by_file.stdout.contains("packages-never-import-apps"));
    let missing = repo.snout(&["explain", "SN-000000"]);
    assert_eq!(missing.code, 2);
    assert!(missing.stderr.contains("no finding matches"));
}

#[test]
fn scoping_by_path_rule_and_limit() {
    let repo = Repo::copy_of("cli-messy-scope", MESSY);
    assert_eq!(
        repo.findings(&["packages"]),
        ["packages-never-import-apps packages/audio/src/skip.ts:1 error"]
    );
    assert_eq!(
        repo.findings(&["--rule", "infer/duplicate"]),
        ["infer/duplicate-code apps/player/src/modules/episodes/helpers/slug.ts:8 warn"]
    );
    let limited = repo
        .snout(&["sniff", "--format", "json", "--limit", "2"])
        .json();
    assert_eq!(limited["findings"].as_array().unwrap().len(), 2);
    assert_eq!(limited["total"], 9);
    let unknown = repo.snout(&["sniff", "--rule", "nope"]);
    assert_eq!(unknown.code, 2);
    assert!(unknown.stderr.contains("no rule id starts with `nope`"));
}

#[test]
fn exit_codes() {
    let repo = Repo::copy_of("cli-messy-exit", MESSY);
    assert_eq!(repo.snout(&["sniff"]).code, 1);
    // Warnings alone pass, unless capped.
    assert_eq!(repo.snout(&["sniff", "--rule", "infer/duplicate"]).code, 0);
    assert_eq!(
        repo.snout(&["sniff", "--rule", "infer/duplicate", "--max-warnings", "0"])
            .code,
        1
    );
    repo.write("snout.jsonc", "{ not json");
    let broken = repo.snout(&["sniff"]);
    assert_eq!(broken.code, 2);
    assert!(broken.stderr.contains("snout.jsonc"), "{}", broken.stderr);
}

#[test]
fn baseline_accepts_what_exists_and_reports_what_is_new() {
    let repo = Repo::copy_of("cli-messy-baseline", MESSY);
    let saved = repo.snout(&["sniff", "--update-baseline"]);
    assert_eq!(saved.code, 0, "{}", saved.stderr);
    let clean = repo.snout(&["sniff", "--format", "json"]);
    assert_eq!(clean.code, 0);
    // Seven accepted findings; the two new dependencies are now known ones.
    assert_eq!(clean.json()["summary"]["baselined"], 7);
    assert!(clean.json()["findings"].as_array().unwrap().is_empty());
    assert_eq!(repo.findings(&["--no-baseline"]).len(), 7);

    // An accepted finding stays accepted when its line moves.
    let slug = repo.read("apps/player/src/modules/episodes/helpers/slug.ts");
    repo.write(
        "apps/player/src/modules/episodes/helpers/slug.ts",
        &format!("// moved down\n\n{slug}"),
    );
    assert!(repo.findings(&[]).is_empty(), "{:?}", repo.findings(&[]));

    repo.write(
        "apps/studio/src/new.ts",
        "import { player } from \"../../player/src/app\";\nexport const x = player;\n",
    );
    assert_eq!(
        repo.findings(&[]),
        ["apps-independent apps/studio/src/new.ts:1 error"]
    );
}

#[test]
fn diff_reports_only_what_the_branch_touched() {
    let repo = Repo::copy_of("cli-messy-diff", MESSY);
    repo.commit_all("base");
    repo.git(&["checkout", "-q", "-b", "feature"]);
    let clean = repo.snout(&["sniff", "--format", "json", "--diff", "main"]);
    assert_eq!(clean.code, 0, "{}", clean.stderr);
    // The two new dependencies already exist on main, so seven findings remain, none in the diff.
    assert_eq!(clean.json()["summary"]["outsideDiff"], 7);

    // Untracked, then committed: both count as changed.
    repo.write(
        "apps/studio/src/new.ts",
        "import { player } from \"../../player/src/app\";\nexport const x = player;\n",
    );
    let want = ["apps-independent apps/studio/src/new.ts:1 error"];
    assert_eq!(repo.findings(&["--diff", "main"]), want);
    repo.commit_all("cross the apps");
    assert_eq!(repo.findings(&["--diff"]), want);

    // A cycle is reported when the branch touched any file on it.
    repo.write(
        "apps/player/src/modules/episodes/episode-labels.ts",
        &(repo.read("apps/player/src/modules/episodes/episode-labels.ts") + "\n// touched\n"),
    );
    assert_eq!(
        repo.findings(&["--diff", "main", "--rule", "no-cycles"]),
        ["no-cycles apps/player/src/modules/episodes/episode-format.ts:1 error"]
    );

    let bad = repo.snout(&["sniff", "--diff", "no-such-branch"]);
    assert_eq!(bad.code, 2);
    assert!(bad.stderr.contains("is not a branch or commit"));
}

#[test]
fn the_cache_gives_the_same_answer() {
    let repo = Repo::copy_of("cli-messy-cache", MESSY);
    let cold = repo.snout_cached(&["sniff", "--format", "json"]).json();
    assert!(repo.exists(".snout/cache.bin"));
    let warm = repo.snout_cached(&["sniff", "--format", "json"]).json();
    assert_eq!(cold["findings"], warm["findings"]);

    // An edited file is re-read; a new file changes how imports resolve.
    repo.write(
        "apps/player/src/modules/episodes/helpers/slug.ts",
        "export const slug = 1;\n",
    );
    repo.write(
        "apps/studio/src/new.ts",
        "import { player } from \"../../player/src/app\";\nexport const x = player;\n",
    );
    let after = repo.snout_cached(&["sniff", "--format", "json"]).json();
    let fresh = repo.snout(&["sniff", "--format", "json"]).json();
    assert_eq!(after["findings"], fresh["findings"]);
    assert_ne!(after["findings"], cold["findings"]);
}

#[test]
fn init_proposes_rules_that_already_hold() {
    let repo = Repo::copy_of("cli-messy-init", MESSY);
    std::fs::remove_file(repo.dir.join("snout.jsonc")).unwrap();
    std::fs::remove_dir_all(repo.dir.join(".snout")).unwrap();
    let v = repo.snout(&["init", "--json"]).json();
    let ids: Vec<String> = v["proposals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            format!(
                "{} ({} today)",
                p["rule"]["id"].as_str().unwrap(),
                p["violations"]
            )
        })
        .collect();
    assert_eq!(
        ids,
        [
            "apps-independent (1 today)",
            "packages-independent (0 today)",
            "no-test-imports (0 today)",
            "no-cycles (1 today)",
            "no-junk-drawers (1 today)",
            "folder-size (0 today)",
        ]
    );
    assert_eq!(
        serde_json::to_string(&v["elements"]).unwrap(),
        r#"{"module":"apps/{app}/src/modules/{module}/**","app":"apps/{app}/**","package":"packages/{package}/**"}"#
    );

    let written = repo.snout(&["init", "--write"]);
    assert_eq!(written.code, 0, "{}", written.stderr);
    assert!(repo.exists("snout.jsonc") && repo.exists(".snout/schema.json"));
    // The written config loads, and its rules find what init counted.
    let found = repo.findings(&["--rule", "apps-independent"]);
    assert_eq!(found.len(), 1, "{found:?}");
    let again = repo.snout(&["init", "--write"]);
    assert_eq!(again.code, 2);
    assert!(again.stderr.contains("pass --force to overwrite"));
}

#[test]
fn init_copes_with_route_folders_and_hyphenated_names() {
    let repo = Repo::new(
        "cli-init-folders",
        &[("package.json", r#"{ "name": "app" }"#)],
    );
    for unit in ["albums", "people", "places", "[[id]]"] {
        for file in ["+page.ts", "load.ts", "form.ts"] {
            repo.write(
                &format!("src/routes/(user)/{unit}/{file}"),
                "export const a = 1;\n",
            );
        }
    }
    for unit in ["billing", "search", "upload"] {
        for file in ["flag.ts", "rollout.ts"] {
            repo.write(
                &format!("src/feature-flags/{unit}/{file}"),
                "export const a = 1;\n",
            );
        }
    }
    let run = repo.snout(&["init", "--json"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(
        serde_json::to_string(&run.json()["elements"]).unwrap(),
        r#"{"feature-flag":"src/feature-flags/{feature_flag}/**"}"#
    );
    assert_eq!(repo.snout(&["init", "--write"]).code, 0);
    assert_eq!(repo.snout(&["sniff"]).code, 0);
}

#[test]
fn init_agent_installs_the_skill_and_hooks_once() {
    let repo = Repo::new(
        "cli-init-agent",
        &[(
            ".claude/settings.json",
            r#"{ "permissions": { "allow": ["Bash(ls:*)"] } }"#,
        )],
    );
    assert_eq!(repo.snout(&["init", "--agent"]).code, 0);
    assert_eq!(repo.snout(&["init", "--agent"]).code, 0);
    assert!(
        repo.read(".claude/skills/snout/SKILL.md")
            .starts_with("---\nname: snout\n")
    );
    assert_eq!(
        repo.read(".claude/skills/snout/SKILL.md"),
        repo.read(".agents/skills/snout/SKILL.md")
    );
    let settings: serde_json::Value =
        serde_json::from_str(&repo.read(".claude/settings.json")).unwrap();
    assert_eq!(settings["permissions"]["allow"][0], "Bash(ls:*)");
    assert_eq!(
        settings["hooks"]["PostToolUse"],
        serde_json::json!([{ "matcher": "Edit|Write|MultiEdit|Bash",
            "hooks": [{ "type": "command", "command": "snout hook claude" }] }])
    );
    assert_eq!(
        settings["hooks"]["Stop"],
        serde_json::json!([{ "hooks": [{ "type": "command", "command": "snout hook claude-stop" }] }])
    );
}

#[test]
fn init_agent_writes_agents_md_and_codex_hooks() {
    let repo = Repo::new(
        "cli-init-agent-codex",
        &[
            ("AGENTS.md", "# Our repo\n\nUse pnpm.\n"),
            (
                ".codex/hooks.json",
                r#"{ "hooks": { "Stop": [{ "hooks": [{ "type": "command", "command": "./notify.sh" }] }] } }"#,
            ),
        ],
    );
    let run = repo.snout(&["init", "--agent", "codex"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_golden("agents-block.md", &repo.read("AGENTS.md"));
    let hooks: serde_json::Value = serde_json::from_str(&repo.read(".codex/hooks.json")).unwrap();
    assert_eq!(
        hooks["hooks"],
        serde_json::json!({
            "Stop": [
                { "hooks": [{ "type": "command", "command": "./notify.sh" }] },
                { "hooks": [{ "type": "command", "command": "snout hook codex-stop" }] }
            ],
            "PostToolUse": [{ "matcher": "apply_patch|Bash",
                "hooks": [{ "type": "command", "command": "snout hook codex" }] }]
        })
    );
    // Only Codex was asked for.
    assert!(repo.exists(".agents/skills/snout/SKILL.md"));
    assert!(!repo.exists(".claude"));

    // A second run changes nothing; text added around the section stays.
    let first = repo.read("AGENTS.md");
    repo.write(
        "AGENTS.md",
        &format!("{first}\n## Testing\n\nRun vitest.\n"),
    );
    assert_eq!(repo.snout(&["init", "--agent"]).code, 0);
    assert_eq!(
        repo.read("AGENTS.md"),
        format!("{first}\n## Testing\n\nRun vitest.\n")
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&repo.read(".codex/hooks.json")).unwrap(),
        hooks
    );
    assert!(repo.exists(".claude/settings.json"));

    let unknown = repo.snout(&["init", "--agent", "cursor"]);
    assert_eq!(unknown.code, 2);
    assert!(
        unknown
            .stderr
            .contains("no hooks for `cursor` (supported: claude, codex); it still reads AGENTS.md"),
        "{}",
        unknown.stderr
    );
}

#[test]
fn codex_hooks_speak_like_the_claude_ones() {
    let repo = Repo::copy_of("cli-hook-codex", MESSY);
    repo.snout(&["sniff", "--update-baseline"]);
    repo.commit_all("base");
    repo.write(
        "apps/studio/src/new.ts",
        "import { player } from \"../../player/src/app\";\nexport const x = player;\n",
    );
    // What Codex sends after a shell command or an apply_patch: no file path.
    let payload = serde_json::json!({
        "cwd": repo.dir, "hook_event_name": "PostToolUse", "tool_name": "apply_patch",
        "tool_input": { "command": "*** Begin Patch ..." }
    })
    .to_string();
    let hit = repo.snout_stdin(&["hook", "codex"], &payload);
    assert_eq!(hit.code, 2);
    assert!(
        hit.stderr
            .contains("error apps-independent apps/studio/src/new.ts:1")
    );
    let stop = |active: bool| {
        repo.snout_stdin(
            &["hook", "codex-stop"],
            &serde_json::json!({ "cwd": repo.dir, "hook_event_name": "Stop", "stop_hook_active": active })
                .to_string(),
        )
        .code
    };
    assert_eq!((stop(false), stop(true)), (2, 0));
    let unknown = repo.snout_stdin(&["hook", "cursor"], "{}");
    assert_eq!(unknown.code, 2);
    assert!(
        unknown
            .stderr
            .contains("unknown hook `cursor` (supported: claude, claude-stop, codex, codex-stop)")
    );
}

fn edit_payload(repo: &Repo, file: &str) -> String {
    serde_json::json!({
        "cwd": repo.dir,
        "tool_name": "Edit",
        "tool_input": { "file_path": repo.dir.join(file) },
    })
    .to_string()
}

#[test]
fn claude_edit_hook_interrupts_on_errors_in_the_edited_file() {
    let repo = Repo::copy_of("cli-hook-edit", MESSY);
    repo.snout(&["sniff", "--update-baseline"]);
    repo.commit_all("base");

    // Nothing new in the file: silent.
    let quiet = repo.snout_stdin(
        &["hook", "claude"],
        &edit_payload(&repo, "apps/studio/src/app.ts"),
    );
    assert_eq!((quiet.code, quiet.stderr.as_str()), (0, ""));

    repo.write(
        "apps/studio/src/new.ts",
        "import { player } from \"../../player/src/app\";\nexport const x = player;\n",
    );
    let hit = repo.snout_stdin(
        &["hook", "claude"],
        &edit_payload(&repo, "apps/studio/src/new.ts"),
    );
    assert_eq!(hit.code, 2);
    assert!(
        hit.stderr
            .starts_with("snout found architecture issues in apps/studio/src/new.ts:\n\nerror apps-independent apps/studio/src/new.ts:1 ["),
        "{}",
        hit.stderr
    );

    // A warning alone does not interrupt an edit.
    std::fs::remove_file(repo.dir.join("apps/studio/src/new.ts")).unwrap();
    repo.write(
        "apps/player/src/modules/queue/queue.ts",
        &format!(
            "import {{ track }} from \"../analytics/track\";\n{}\nexport const t = track;\n",
            repo.read("apps/player/src/modules/queue/queue.ts")
        ),
    );
    assert_eq!(
        repo.findings(&[]),
        ["infer/new-element-edge apps/player/src/modules/queue/queue.ts:1 warn"]
    );
    let warn_only = repo.snout_stdin(
        &["hook", "claude"],
        &edit_payload(&repo, "apps/player/src/modules/queue/queue.ts"),
    );
    assert_eq!(warn_only.code, 0, "{}", warn_only.stderr);

    // The end of the turn reports warnings too, once.
    let stop = repo.snout_stdin(
        &["hook", "claude-stop"],
        &serde_json::json!({ "cwd": repo.dir }).to_string(),
    );
    assert_eq!(stop.code, 2);
    assert!(
        stop.stderr.starts_with("snout: before you finish"),
        "{}",
        stop.stderr
    );
    assert!(
        stop.stderr
            .contains("warn infer/new-element-edge apps/player/src/modules/queue/queue.ts:1")
    );
    let continuing = repo.snout_stdin(
        &["hook", "claude-stop"],
        &serde_json::json!({ "cwd": repo.dir, "stop_hook_active": true }).to_string(),
    );
    assert_eq!(continuing.code, 0);
}

#[test]
fn claude_shell_hook_checks_uncommitted_changes() {
    let repo = Repo::copy_of("cli-hook-shell", MESSY);
    repo.snout(&["sniff", "--update-baseline"]);
    repo.commit_all("base");
    let payload = serde_json::json!({
        "cwd": repo.dir, "tool_name": "Bash", "tool_input": { "command": "sed -i ..." }
    })
    .to_string();
    assert_eq!(repo.snout_stdin(&["hook", "claude"], &payload).code, 0);
    repo.write(
        "apps/studio/src/new.ts",
        "import { player } from \"../../player/src/app\";\nexport const x = player;\n",
    );
    let hit = repo.snout_stdin(&["hook", "claude"], &payload);
    assert_eq!(hit.code, 2);
    assert!(
        hit.stderr
            .contains("error apps-independent apps/studio/src/new.ts:1")
    );
}

#[test]
fn hooks_stay_silent_without_a_config() {
    let repo = Repo::new(
        "cli-hook-no-config",
        &[("src/a.ts", "export const a = 1;\n")],
    );
    let run = repo.snout_stdin(&["hook", "claude"], &edit_payload(&repo, "src/a.ts"));
    assert_eq!((run.code, run.stderr.as_str()), (0, ""));
    let stop = repo.snout_stdin(
        &["hook", "claude-stop"],
        &serde_json::json!({ "cwd": repo.dir }).to_string(),
    );
    assert_eq!(stop.code, 0);
}
