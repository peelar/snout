//! The inferred rules: undeclared dependencies, copied code, new coupling between modules.

mod support;
use support::Repo;

/// Long enough (60+ tokens) to count as a renamed copy when only the names differ.
fn helper(name: &str, input: &str, acc: &str) -> String {
    format!(
        "export function {name}({input}: string[]): string {{\n  const {acc}: string[] = [];\n  for (const item of {input}) {{\n    const trimmed = item.trim().toLowerCase();\n    if (trimmed.length === 0) {{\n      continue;\n    }}\n    if (trimmed.startsWith(\"#\")) {{\n      {acc}.push(trimmed.slice(1));\n    }} else {{\n      {acc}.push(trimmed.replace(/\\s+/g, \"-\"));\n    }}\n  }}\n  return {acc}.join(\",\");\n}}\n"
    )
}

fn user(import_from: &str, name: &str) -> String {
    format!("import {{ {name} }} from \"{import_from}\";\nexport const used = {name}([]);\n")
}

#[test]
fn undeclared_dependency() {
    let repo = Repo::new(
        "infer-undeclared",
        &[
            (
                "package.json",
                r#"{ "name": "root", "private": true, "workspaces": ["packages/*"], "devDependencies": { "vitest": "1" } }"#,
            ),
            (
                "packages/a/package.json",
                r#"{ "name": "@acme/a", "dependencies": { "zod": "1" }, "peerDependencies": { "react": "18" } }"#,
            ),
            (
                "packages/a/src/index.ts",
                "import { z } from \"zod\";\nimport React from \"react\";\nimport fs from \"node:fs\";\nimport path from \"path\";\nimport type { Dayjs } from \"dayjs\";\nimport slugify from \"slugify\";\nimport pick from \"lodash/pick\";\nimport { b } from \"@acme/b\";\nimport { page } from \"$app/state\";\nimport register from \"virtual:pwa-register\";\nimport { t } from \"#i18n\";\nimport icon from \"~icons/mdi/home\";\nexport const more = [page, register, t, icon];\nexport const all = [z, React, fs, path, slugify, pick, b];\nexport type D = Dayjs;\n",
            ),
            (
                "packages/b/package.json",
                r#"{ "name": "@acme/b", "main": "src/index.ts" }"#,
            ),
            ("packages/b/src/index.ts", "export const b = 1;\n"),
        ],
    );
    assert_eq!(
        repo.findings(&[]),
        [
            "infer/undeclared-dependency packages/a/src/index.ts:6 error",
            "infer/undeclared-dependency packages/a/src/index.ts:7 error",
            "infer/undeclared-dependency packages/a/src/index.ts:8 error",
        ]
    );
    repo.write(
        "snout.jsonc",
        r#"{ "infer": { "undeclaredDependency": "off" } }"#,
    );
    assert!(repo.findings(&[]).is_empty());
}

#[test]
fn a_copy_and_a_renamed_copy_are_reported_on_the_newer_file() {
    let repo = Repo::new(
        "infer-duplicate-pair",
        &[
            ("package.json", r#"{ "name": "app" }"#),
            (
                "src/tags/normalize.ts",
                &helper("normalizeTags", "tags", "out"),
            ),
            ("src/tags/use.ts", &user("./normalize", "normalizeTags")),
            (
                "src/search/clean.ts",
                &helper("cleanTerms", "terms", "result"),
            ),
        ],
    );
    assert_eq!(
        repo.findings(&[]),
        ["infer/duplicate-code src/search/clean.ts:1 warn"]
    );
    let v = repo.snout(&["sniff", "--format", "json"]).json();
    assert_eq!(
        v["findings"][0]["message"],
        "`cleanTerms` (named `normalizeTags` there) is a near copy of the one in `src/tags/normalize.ts`"
    );
    assert_eq!(v["findings"][0]["related"][0], "src/tags/normalize.ts");
}

#[test]
fn three_look_alikes_are_a_template_not_a_copy() {
    let repo = Repo::new(
        "infer-duplicate-family",
        &[
            ("package.json", r#"{ "name": "app" }"#),
            ("src/a/one.ts", &helper("one", "tags", "out")),
            ("src/a/use.ts", &user("./one", "one")),
            ("src/b/two.ts", &helper("two", "terms", "result")),
            ("src/b/use.ts", &user("./two", "two")),
            ("src/c/three.ts", &helper("three", "words", "kept")),
            ("src/c/use.ts", &user("./three", "three")),
        ],
    );
    assert!(repo.findings(&[]).is_empty(), "{:?}", repo.findings(&[]));
}

#[test]
fn a_copy_that_joins_an_accepted_pair_is_reported() {
    let repo = Repo::new(
        "infer-duplicate-third",
        &[
            ("package.json", r#"{ "name": "app" }"#),
            ("src/a/one.ts", &helper("one", "tags", "out")),
            ("src/a/use.ts", &user("./one", "one")),
            ("src/b/two.ts", &helper("two", "terms", "result")),
        ],
    );
    assert_eq!(
        repo.findings(&[]),
        ["infer/duplicate-code src/b/two.ts:1 warn"]
    );
    assert_eq!(repo.snout(&["sniff", "--update-baseline"]).code, 0);
    assert!(repo.findings(&[]).is_empty());

    // The third look-alike is a copy of the pair, not the start of a template.
    repo.write("src/c/three.ts", &helper("three", "words", "kept"));
    let v = repo.snout(&["sniff", "--format", "json"]).json();
    assert_eq!(
        support::lines(&v),
        ["infer/duplicate-code src/c/three.ts:1 warn"]
    );
    assert_eq!(
        v["findings"][0]["message"],
        "`three` (named `one` there) is a near copy of the one in `src/a/one.ts`"
    );
    assert_eq!(
        v["findings"][0]["evidence"],
        "100% of 4-token sequences match, ignoring names (112 and 112 tokens); 3 look-alikes now, and this one is new"
    );

    // Accepted, the three are a template family: a fourth member is expected.
    assert_eq!(repo.snout(&["sniff", "--update-baseline"]).code, 0);
    repo.write("src/d/four.ts", &helper("four", "labels", "seen"));
    assert!(repo.findings(&[]).is_empty(), "{:?}", repo.findings(&[]));
}

#[test]
fn a_third_identical_twin_does_not_hide_behind_the_accepted_pair() {
    let repo = Repo::new(
        "infer-duplicate-twins",
        &[
            ("package.json", r#"{ "name": "app" }"#),
            ("src/a/normalize.ts", &helper("normalize", "tags", "out")),
            ("src/a/use.ts", &user("./normalize", "normalize")),
            ("src/z/normalize.ts", &helper("normalize", "tags", "out")),
        ],
    );
    assert_eq!(repo.snout(&["sniff", "--update-baseline"]).code, 0);
    repo.write("src/m/normalize.ts", &helper("normalize", "tags", "out"));
    assert_eq!(
        repo.findings(&[]),
        ["infer/duplicate-code src/m/normalize.ts:1 warn"]
    );
}

#[test]
fn copies_added_on_a_branch_are_judged_against_its_base() {
    let repo = Repo::new(
        "infer-duplicate-diff",
        &[
            ("package.json", r#"{ "name": "app" }"#),
            (".gitignore", ".snout/cache.bin\n"),
            ("src/a/one.ts", &helper("one", "tags", "out")),
            ("src/a/use.ts", &user("./one", "one")),
            // An existing template family.
            ("src/hooks/a.ts", &handler("onA")),
            ("src/hooks/b.ts", &handler("onB")),
            ("src/hooks/c.ts", &handler("onC")),
            (
                "src/hooks/index.ts",
                "import { onA } from \"./a\";\nimport { onB } from \"./b\";\nimport { onC } from \"./c\";\nexport const hooks = [onA, onB, onC];\n",
            ),
        ],
    );
    repo.commit_all("base");
    repo.git(&["checkout", "-q", "-b", "feature"]);
    // Two copies of one existing function: both are copies.
    repo.write("src/b/two.ts", &helper("two", "terms", "result"));
    repo.write("src/c/three.ts", &helper("three", "words", "kept"));
    // One more member of the family: expected.
    repo.write("src/hooks/d.ts", &handler("onD"));
    assert_eq!(
        repo.findings(&["--diff", "main"]),
        [
            "infer/duplicate-code src/b/two.ts:1 warn",
            "infer/duplicate-code src/c/three.ts:1 warn",
        ]
    );
    // Without a base to compare with, three look-alikes stay a template.
    assert!(repo.findings(&[]).is_empty());
}

#[test]
fn three_new_look_alikes_on_a_branch_are_a_new_template() {
    let repo = Repo::new(
        "infer-duplicate-diff-template",
        &[
            ("package.json", r#"{ "name": "app" }"#),
            (".gitignore", ".snout/cache.bin\n"),
            ("src/main.ts", "export const main = 1;\n"),
        ],
    );
    repo.commit_all("base");
    repo.write("src/hooks/a.ts", &handler("onA"));
    repo.write("src/hooks/b.ts", &handler("onB"));
    repo.write("src/hooks/c.ts", &handler("onC"));
    repo.write("src/hooks/index.ts", "import { onA } from \"./a\";\nimport { onB } from \"./b\";\nimport { onC } from \"./c\";\nexport const hooks = [onA, onB, onC];\n");
    assert!(repo.findings(&["--diff", "main"]).is_empty());
}

/// A second body, unlike `helper`, also long enough to count when renamed.
fn handler(name: &str) -> String {
    format!(
        "export async function {name}(request: Request): Promise<Response> {{\n  const url = new URL(request.url);\n  const page = Number(url.searchParams.get(\"page\") ?? \"1\");\n  if (Number.isNaN(page) || page < 1) {{\n    return new Response(\"bad page\", {{ status: 400 }});\n  }}\n  const rows = await fetch(`https://example.com/rows?page=${{page}}`).then((r) => r.json());\n  return Response.json({{ rows, page }});\n}}\n"
    )
}

#[test]
fn duplicate_detection_skips_generated_code() {
    let generated = format!(
        "// @generated by codegen\n{}",
        helper("normalizeTags", "tags", "out")
    );
    let repo = Repo::new(
        "infer-duplicate-generated",
        &[
            ("package.json", r#"{ "name": "app" }"#),
            ("src/gen/tags.ts", &generated),
            (
                "src/tags/normalize.ts",
                &helper("normalizeTags", "tags", "out"),
            ),
            ("src/tags/use.ts", &user("./normalize", "normalizeTags")),
        ],
    );
    assert!(repo.findings(&[]).is_empty(), "{:?}", repo.findings(&[]));
    // The same file without the header is a copy.
    repo.write("src/gen/tags.ts", &helper("normalizeTags", "tags", "out"));
    assert_eq!(
        repo.findings(&[]),
        ["infer/duplicate-code src/gen/tags.ts:1 warn"]
    );
}

#[test]
fn duplicate_detection_skips_entry_points() {
    let repo = Repo::new(
        "infer-duplicate-entries",
        &[
            ("package.json", r#"{ "name": "app" }"#),
            // Framework entry files, and scripts nothing imports.
            ("src/app/a/route.ts", &handler("GET")),
            ("src/scripts/sync.ts", &handler("syncRows")),
        ],
    );
    assert!(repo.findings(&[]).is_empty(), "{:?}", repo.findings(&[]));
    // Once other code imports one of them, it is a module, and the pair is a copy.
    repo.write("src/scripts/use.ts", &user("./sync", "syncRows"));
    assert_eq!(
        repo.findings(&[]),
        ["infer/duplicate-code src/app/a/route.ts:1 warn"]
    );
}

#[test]
fn a_copy_of_code_a_shared_package_exports() {
    let repo = Repo::new(
        "infer-duplicate-shared",
        &[
            (
                "package.json",
                r#"{ "name": "root", "private": true, "workspaces": ["apps/*", "packages/*"] }"#,
            ),
            (
                "packages/text/package.json",
                r#"{ "name": "@acme/text", "main": "src/index.ts" }"#,
            ),
            (
                "packages/text/src/index.ts",
                &helper("normalizeTags", "tags", "out"),
            ),
            (
                "apps/web/package.json",
                r#"{ "name": "@acme/web", "dependencies": { "@acme/text": "workspace:*" } }"#,
            ),
            ("apps/web/src/main.ts", &user("@acme/text", "normalizeTags")),
            (
                "apps/web/src/copy.ts",
                &helper("cleanTerms", "terms", "result"),
            ),
        ],
    );
    let v = repo.snout(&["sniff", "--format", "json"]).json();
    assert_eq!(
        support::lines(&v),
        ["infer/duplicate-code apps/web/src/copy.ts:1 warn"]
    );
    assert_eq!(
        v["findings"][0]["message"],
        "`cleanTerms` is a near copy of `normalizeTags` exported by `@acme/text`"
    );
}

const MODULES: &str = r#"{ "elements": { "module": "src/modules/{name}/**" } }"#;

fn modules(name: &str) -> Repo {
    Repo::new(
        name,
        &[
            ("package.json", r#"{ "name": "app" }"#),
            ("snout.jsonc", MODULES),
            ("src/modules/cart/cart.ts", "export const cart = 1;\n"),
            (
                "src/modules/checkout/checkout.ts",
                "import { cart } from \"../cart/cart\";\nexport const checkout = cart;\n",
            ),
            ("src/modules/search/search.ts", "export const search = 1;\n"),
        ],
    )
}

#[test]
fn new_element_edge_against_the_baseline() {
    let repo = modules("infer-edge-baseline");
    // Without a baseline there is nothing to compare against.
    assert!(repo.findings(&[]).is_empty());
    assert_eq!(repo.snout(&["sniff", "--update-baseline"]).code, 0);
    assert!(repo.findings(&[]).is_empty());

    // A known dependency used from another file is not new.
    repo.write(
        "src/modules/checkout/again.ts",
        "import { cart } from \"../cart/cart\";\nexport const again = cart;\n",
    );
    assert!(repo.findings(&[]).is_empty());

    // Two modules that never depended on each other.
    repo.write(
        "src/modules/search/search.ts",
        "import { cart } from \"../cart/cart\";\nexport const search = cart;\n",
    );
    assert_eq!(
        repo.findings(&[]),
        ["infer/new-element-edge src/modules/search/search.ts:1 warn"]
    );

    // The reverse of a known dependency closes a loop.
    repo.write(
        "src/modules/cart/cart.ts",
        "import { checkout } from \"../checkout/checkout\";\nexport const cart = () => checkout;\n",
    );
    assert_eq!(
        repo.findings(&[]),
        [
            "infer/new-element-edge src/modules/cart/cart.ts:1 error",
            "infer/new-element-edge src/modules/search/search.ts:1 warn",
        ]
    );

    // A module added after the baseline is expected to gain dependencies.
    repo.write(
        "src/modules/wishlist/wishlist.ts",
        "import { search } from \"../search/search\";\nexport const wishlist = search;\n",
    );
    assert_eq!(repo.findings(&[]).len(), 2);
}

#[test]
fn new_element_edge_against_the_base_revision() {
    let repo = modules("infer-edge-diff");
    repo.write(".gitignore", ".snout/cache.bin\n");
    repo.commit_all("base");
    repo.git(&["checkout", "-q", "-b", "feature"]);
    repo.write(
        "src/modules/search/search.ts",
        "import { cart } from \"../cart/cart\";\nexport const search = cart;\n",
    );
    // No baseline: only --diff knows what the modules looked like before.
    assert!(repo.findings(&[]).is_empty());
    assert_eq!(
        repo.findings(&["--diff", "main"]),
        ["infer/new-element-edge src/modules/search/search.ts:1 warn"]
    );
    repo.commit_all("couple search to cart");
    assert_eq!(
        repo.findings(&["--diff"]),
        ["infer/new-element-edge src/modules/search/search.ts:1 warn"]
    );
    // Allowed by a declared rule: no longer a surprise.
    repo.write(
        "snout.jsonc",
        r#"{ "elements": { "module": "src/modules/{name}/**" },
             "rules": [{ "id": "search-uses-cart", "kind": "imports", "from": "src/modules/search/**", "allow": ["module:{name}", "src/modules/cart/**"] }] }"#,
    );
    assert!(repo.findings(&["--diff", "main"]).is_empty());
}
