//! One test per declared rule kind, on the smallest repo that shows it.

mod support;
use support::Repo;

const PKG: &str = r#"{ "name": "app", "dependencies": { "lodash": "1", "zod": "1" } }"#;

#[test]
fn imports_allow_list() {
    let repo = Repo::new(
        "rules-imports-allow",
        &[
            ("package.json", PKG),
            (
                "snout.jsonc",
                r#"{ "elements": { "worker": "src/workers/{name}/**", "shared": "src/shared/**" },
                     "rules": [{ "id": "isolated", "kind": "imports", "from": "worker",
                                 "allow": ["shared", "npm:zod", "node:path"],
                                 "except": ["src/workers/legacy/**"] }] }"#,
            ),
            ("src/shared/log.ts", "export const log = 1;\n"),
            ("src/other/x.ts", "export const x = 1;\n"),
            ("src/workers/a/own.ts", "export const own = 1;\n"),
            (
                "src/workers/a/main.ts",
                "import { log } from \"../../shared/log\";\nimport { own } from \"./own\";\nimport { z } from \"zod\";\nimport path from \"node:path\";\nimport _ from \"lodash\";\nimport fs from \"node:fs\";\nimport { b } from \"../b/b\";\nimport { x } from \"../../other/x\";\nimport type { B } from \"../b/b\";\nexport const all = [log, own, z, path, _, fs, b, x];\n",
            ),
            (
                "src/workers/b/b.ts",
                "export const b = 1;\nexport type B = number;\n",
            ),
            (
                "src/workers/legacy/old.ts",
                "import { b } from \"../b/b\";\nexport const old = b;\n",
            ),
        ],
    );
    assert_eq!(
        repo.findings(&[]),
        [
            "isolated src/workers/a/main.ts:5 error",
            "isolated src/workers/a/main.ts:6 error",
            "isolated src/workers/a/main.ts:7 error",
            "isolated src/workers/a/main.ts:8 error",
        ]
    );
}

#[test]
fn imports_forbid_and_type_imports() {
    let config = |include_types: bool| {
        format!(
            r#"{{ "elements": {{ "app": "apps/{{name}}/**" }},
                 "rules": [{{ "id": "apps-apart", "kind": "imports", "from": "app",
                             "forbid": ["app", "npm:lodash"], "severity": "warn",
                             "includeTypeImports": {include_types} }}] }}"#
        )
    };
    let repo = Repo::new(
        "rules-imports-forbid",
        &[
            ("package.json", PKG),
            ("snout.jsonc", &config(false)),
            ("apps/a/own.ts", "export const own = 1;\n"),
            (
                "apps/a/main.ts",
                "import { own } from \"./own\";\nimport { b } from \"../b/b\";\nimport type { B } from \"../b/b\";\nimport _ from \"lodash\";\nexport const all = [own, b, _];\nexport type X = B;\n",
            ),
            (
                "apps/b/b.ts",
                "export const b = 1;\nexport type B = number;\n",
            ),
        ],
    );
    assert_eq!(
        repo.findings(&[]),
        [
            "apps-apart apps/a/main.ts:2 warn",
            "apps-apart apps/a/main.ts:4 warn",
        ]
    );
    repo.write("snout.jsonc", &config(true));
    assert_eq!(
        repo.findings(&[]),
        [
            "apps-apart apps/a/main.ts:2 warn",
            "apps-apart apps/a/main.ts:3 warn",
            "apps-apart apps/a/main.ts:4 warn",
        ]
    );
}

#[test]
fn layers_point_one_way() {
    let repo = Repo::new(
        "rules-layers",
        &[
            ("package.json", PKG),
            (
                "snout.jsonc",
                r#"{ "rules": [{ "id": "layers", "kind": "layers",
                               "order": ["src/ui/**", "src/features/**", "src/domain/**"] }] }"#,
            ),
            (
                "src/ui/button.ts",
                "import { cart } from \"../features/cart\";\nexport const button = cart;\n",
            ),
            (
                "src/features/cart.ts",
                "import { price } from \"../domain/price\";\nexport const cart = price;\n",
            ),
            (
                "src/domain/price.ts",
                "import { button } from \"../ui/button\";\nexport const price = button;\n",
            ),
        ],
    );
    assert_eq!(repo.findings(&[]), ["layers src/domain/price.ts:1 error"]);
}

#[test]
fn cycles_between_files_and_between_elements() {
    let files = [
        ("package.json", PKG),
        (
            "src/modules/a/one.ts",
            "import { two } from \"./two\";\nexport const one = () => two;\n",
        ),
        (
            "src/modules/a/two.ts",
            "import { one } from \"./one\";\nexport const two = () => one;\n",
        ),
        (
            "src/modules/b/b.ts",
            "import { c } from \"../c/c\";\nexport const b = () => c;\n",
        ),
        (
            "src/modules/c/c.ts",
            "import { other } from \"../b/other\";\nexport const c = () => other;\n",
        ),
        ("src/modules/b/other.ts", "export const other = 1;\n"),
    ];
    let mut by_file = files.to_vec();
    by_file.push((
        "snout.jsonc",
        r#"{ "infer": { "newElementEdge": "off" }, "rules": [{ "id": "no-cycles", "kind": "cycles" }] }"#,
    ));
    let repo = Repo::new("rules-cycles-file", &by_file);
    assert_eq!(
        repo.findings(&[]),
        ["no-cycles src/modules/a/one.ts:1 error"]
    );

    let mut by_element = files.to_vec();
    by_element.push((
        "snout.jsonc",
        r#"{ "elements": { "module": "src/modules/{name}/**" }, "infer": { "newElementEdge": "off" },
             "rules": [{ "id": "no-module-cycles", "kind": "cycles", "level": "element" }] }"#,
    ));
    let repo = Repo::new("rules-cycles-element", &by_element);
    assert_eq!(
        repo.findings(&[]),
        ["no-module-cycles src/modules/b/b.ts:1 error"]
    );
}

#[test]
fn entrypoint_guards_package_internals() {
    let repo = Repo::new(
        "rules-entrypoint",
        &[
            ("package.json", PKG),
            (
                "snout.jsonc",
                r#"{ "rules": [{ "id": "core-entry", "kind": "entrypoint",
                               "element": "packages/core/**", "entry": ["src/index.ts"] }] }"#,
            ),
            (
                "packages/core/src/index.ts",
                "export { inner } from \"./inner\";\n",
            ),
            ("packages/core/src/inner.ts", "export const inner = 1;\n"),
            (
                "src/good.ts",
                "import { inner } from \"../packages/core/src/index\";\nexport const good = inner;\n",
            ),
            (
                "src/bad.ts",
                "import { inner } from \"../packages/core/src/inner\";\nexport const bad = inner;\n",
            ),
        ],
    );
    assert_eq!(repo.findings(&[]), ["core-entry src/bad.ts:1 error"]);
}

#[test]
fn placement_by_base_class_and_file_name() {
    let repo = Repo::new(
        "rules-placement",
        &[
            ("package.json", PKG),
            (
                "snout.jsonc",
                r#"{ "elements": { "worker": "src/workers/**" },
                     "rules": [
                       { "id": "workers-in-workers", "kind": "placement",
                         "match": { "extends": "BaseWorker" }, "mustBeIn": ["worker"] },
                       { "id": "billing-in-billing", "kind": "placement",
                         "match": { "fileName": "*billing*" }, "mustBeIn": ["src/modules/billing/**"] }
                     ] }"#,
            ),
            ("src/workers/base.ts", "export class BaseWorker {}\n"),
            (
                "src/workers/mail.ts",
                "import { BaseWorker } from \"./base\";\nexport class MailWorker extends BaseWorker {}\n",
            ),
            (
                "src/routes/stray.ts",
                "import { BaseWorker } from \"../workers/base\";\nexport class StrayWorker extends BaseWorker {}\n",
            ),
            (
                "src/modules/billing/billing-total.ts",
                "export const a = 1;\n",
            ),
            ("src/routes/billing-helper.ts", "export const b = 1;\n"),
        ],
    );
    assert_eq!(
        repo.findings(&[]),
        [
            "billing-in-billing src/routes/billing-helper.ts:1 error",
            "workers-in-workers src/routes/stray.ts:2 error",
        ]
    );
}

#[test]
fn folders_size_and_names() {
    let repo = Repo::new(
        "rules-folders",
        &[
            ("package.json", PKG),
            (
                "snout.jsonc",
                r#"{ "rules": [{ "id": "folders", "kind": "folders", "in": "src/**",
                               "maxFiles": 2, "bannedNames": ["utils"] }] }"#,
            ),
            ("src/big/a.ts", "export const a = 1;\n"),
            ("src/big/b.ts", "export const b = 1;\n"),
            ("src/big/c.ts", "export const c = 1;\n"),
            ("src/small/a.ts", "export const a = 1;\n"),
            ("src/utils/x.ts", "export const x = 1;\n"),
            ("lib/utils/outside-scope.ts", "export const y = 1;\n"),
        ],
    );
    assert_eq!(
        repo.findings(&[]),
        ["folders src/big:0 error", "folders src/utils:0 error"]
    );
}

#[test]
fn element_limits() {
    let repo = Repo::new(
        "rules-limits",
        &[
            ("package.json", PKG),
            (
                "snout.jsonc",
                r#"{ "elements": { "ui": { "path": "src/ui/**",
                       "limits": { "exportedComponents": 1, "exports": 2, "lines": 5, "fileNameMatchesExport": true } } } }"#,
            ),
            (
                "src/ui/Button.tsx",
                "export const Button = () => <button />;\n",
            ),
            (
                "src/ui/Card.tsx",
                "export const Card = () => <div />;\nexport const CardTitle = () => <h2 />;\nexport const size = 1;\n",
            ),
            ("src/ui/Wrong.tsx", "export const Right = () => <div />;\n"),
            ("src/ui/long.ts", "export const long = 1;\n\n\n\n\n\n\n"),
        ],
    );
    assert_eq!(
        repo.findings(&[]),
        [
            "ui.limits.exportedComponents src/ui/Card.tsx:1 error",
            "ui.limits.exports src/ui/Card.tsx:1 error",
            "ui.limits.fileName src/ui/Wrong.tsx:1 error",
            "ui.limits.lines src/ui/long.ts:1 error",
        ]
    );
}

#[test]
fn glossary_flags_avoided_words() {
    let repo = Repo::new(
        "rules-glossary",
        &[
            ("package.json", PKG),
            (
                "snout.jsonc",
                r#"{ "glossary": { "terms": { "worker": { "means": "A process consuming one queue",
                       "avoid": ["job", "task"],
                       "except": { "identifiers": ["*JobId"], "paths": ["src/legacy/**"] } } } } }"#,
            ),
            (
                "src/queue.ts",
                "export function runJob() {}\nexport const legacyJobId = 1;\nexport const worker = 2;\n",
            ),
            ("src/legacy/old.ts", "export function runTask() {}\n"),
        ],
    );
    assert_eq!(repo.findings(&[]), ["glossary src/queue.ts:1 error"]);
}

#[test]
fn snout_ignore_needs_a_reason_and_a_target() {
    let repo = Repo::new(
        "rules-ignore",
        &[
            ("package.json", PKG),
            (
                "snout.jsonc",
                r#"{ "elements": { "app": "apps/{name}/**" },
                     "rules": [{ "id": "apps-apart", "kind": "imports", "from": "app", "forbid": ["app"] }] }"#,
            ),
            (
                "apps/b/b.ts",
                "export const b = 1;\nexport const c = 2;\nexport const d = 3;\n",
            ),
            (
                "apps/a/reasoned.ts",
                "// snout-ignore apps-apart: b owns the constant until it moves to a package\nimport { b } from \"../b/b\";\nexport const x = b;\n",
            ),
            (
                "apps/a/bare.ts",
                "// snout-ignore apps-apart\nimport { c } from \"../b/b\";\nexport const y = c;\n",
            ),
            (
                "apps/a/stale.ts",
                "// snout-ignore apps-apart: nothing here crosses apps any more\nexport const z = 1;\n",
            ),
            (
                "apps/a/unknown.ts",
                "// snout-ignore no-such-rule: typo\nimport { d } from \"../b/b\";\nexport const w = d;\n",
            ),
        ],
    );
    let run = repo.snout(&["sniff", "--format", "json"]);
    let v = run.json();
    assert_eq!(
        support::lines(&v),
        [
            "apps-apart apps/a/unknown.ts:2 error",
            "snout/ignore apps/a/bare.ts:1 warn",
            "snout/ignore apps/a/stale.ts:1 warn",
            "snout/ignore apps/a/unknown.ts:1 warn",
        ]
    );
    assert_eq!(v["summary"]["suppressed"], 2);
}

#[test]
fn imports_resolve_through_aliases_workspaces_and_commonjs() {
    let repo = Repo::new(
        "rules-resolution",
        &[
            (
                "package.json",
                r#"{ "name": "root", "private": true, "workspaces": ["apps/*", "packages/*"] }"#,
            ),
            (
                "snout.jsonc",
                r#"{ "elements": { "app": "apps/{name}/**", "package": "packages/{name}/**" },
                     "infer": { "newElementEdge": "off" },
                     "rules": [
                       { "id": "apps-apart", "kind": "imports", "from": "app", "forbid": ["app"] },
                       { "id": "packages-below", "kind": "imports", "from": "package", "forbid": ["app"] }
                     ] }"#,
            ),
            (
                "apps/web/package.json",
                r#"{ "name": "@acme/web", "dependencies": { "@acme/kit": "workspace:*" } }"#,
            ),
            (
                "apps/web/tsconfig.json",
                r#"{ "compilerOptions": { "baseUrl": ".", "paths": { "@/*": ["src/*"], "@admin/*": ["../admin/src/*"] } } }"#,
            ),
            ("apps/web/src/own.ts", "export const own = 1;\n"),
            (
                "apps/web/src/main.ts",
                "import { own } from \"@/own\";\nimport { kit } from \"@acme/kit\";\nimport { secret } from \"@admin/secret\";\nexport const all = [own, kit, secret];\nexport const lazy = () => import(\"../../admin/src/secret\");\nconst again = require(\"../../admin/src/secret\");\nexport { secret as reexported } from \"../../admin/src/secret\";\n",
            ),
            ("apps/admin/package.json", r#"{ "name": "@acme/admin" }"#),
            ("apps/admin/src/secret.ts", "export const secret = 1;\n"),
            (
                "packages/kit/package.json",
                r#"{ "name": "@acme/kit", "main": "src/index.ts" }"#,
            ),
            ("packages/kit/src/index.ts", "export const kit = 1;\n"),
        ],
    );
    assert_eq!(
        repo.findings(&[]),
        [
            "apps-apart apps/web/src/main.ts:3 error",
            "apps-apart apps/web/src/main.ts:5 error",
            "apps-apart apps/web/src/main.ts:6 error",
            "apps-apart apps/web/src/main.ts:7 error",
        ]
    );
}

#[test]
fn vue_and_svelte_files_are_part_of_the_graph() {
    let repo = Repo::new(
        "rules-sfc",
        &[
            (
                "package.json",
                r#"{ "name": "app", "dependencies": { "vue": "3" } }"#,
            ),
            (
                "snout.jsonc",
                r#"{ "elements": { "feature": "src/features/{name}/**", "ui": "src/ui/**" },
                     "infer": { "newElementEdge": "off" },
                     "rules": [
                       { "id": "features-apart", "kind": "imports", "from": "feature", "allow": ["ui", "npm:*"] },
                       { "id": "ui-below", "kind": "imports", "from": "ui", "forbid": ["feature"] },
                       { "id": "no-cycles", "kind": "cycles" }
                     ] }"#,
            ),
            (
                "src/ui/Button.vue",
                "<template>\n  <button><slot /></button>\n</template>\n\n<script setup lang=\"ts\">\nimport { ref } from \"vue\";\nimport { total } from \"../features/cart/total\";\nconst count = ref<number>(total);\n</script>\n",
            ),
            ("src/features/cart/total.ts", "export const total = 1;\n"),
            (
                "src/features/cart/Cart.vue",
                "<script lang=\"ts\">\nexport default { name: \"Cart\" };\n</script>\n\n<script setup lang=\"ts\">\nimport Button from \"../../ui/Button.vue\";\nimport Badge from \"../wishlist/Badge.svelte\";\nimport dayjs from \"dayjs\";\n</script>\n\n<template>\n  <Button /><Badge />\n</template>\n",
            ),
            (
                "src/features/wishlist/Badge.svelte",
                "<script context=\"module\">\n  export const size = 1;\n</script>\n\n<script>\n  import Other from \"./Other.svelte\";\n  export let label = \"\";\n  $: shown = label.trim();\n</script>\n\n<span>{shown}</span>\n<Other />\n",
            ),
            (
                "src/features/wishlist/Other.svelte",
                "<script lang=\"ts\">\n  import Badge from \"./Badge.svelte\";\n  let n: number = 1;\n</script>\n\n<Badge label={String(n)} />\n",
            ),
        ],
    );
    assert_eq!(
        repo.findings(&[]),
        [
            "features-apart src/features/cart/Cart.vue:7 error",
            "infer/undeclared-dependency src/features/cart/Cart.vue:8 error",
            "no-cycles src/features/wishlist/Badge.svelte:6 error",
            "ui-below src/ui/Button.vue:7 error",
        ]
    );
}
