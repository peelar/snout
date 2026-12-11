# messy

A small podcast platform: a `player` app, a `studio` app for creators, and two shared packages. The rules are in [`snout.jsonc`](snout.jsonc), and [`.snout/baseline.json`](.snout/baseline.json) records the module dependencies from before somebody had a bad afternoon.

```sh
snout sniff
```

Spoilers, the nine problems:

1. `player` imports a file from the `studio` app.
2. `@acme/audio` imports from the `player` app.
3. `episodes/helpers/slug.ts` imports `@acme/errors/src/base-error` instead of `@acme/errors`.
4. It also imports `slugify`, which `apps/player/package.json` doesn't list.
5. It sits in a folder called `helpers/`.
6. It contains a copy of `normalizeQuery` from the `search` module.
7. `episode-format.ts` and `episode-labels.ts` import each other.
8. `episodes` now imports from `playback`. `playback` already uses `queue` and `queue` uses `episodes`, so the three modules form a loop, although no files in them do.
9. `search` now imports from `analytics`, which it never did before. That's a warning, not an error: it could be fine.

## Compared with ESLint

[`eslint.config.mjs`](eslint.config.mjs) is the closest ESLint setup to `snout.jsonc`, using eslint-plugin-boundaries and eslint-plugin-import-x:

```sh
pnpm install && pnpm eslint
```

It finds problems 1, 2, 3 and 7. It finds 4 too once `slugify` is installed anywhere Node can resolve it. It doesn't find 5, 6, 8 or 9.
