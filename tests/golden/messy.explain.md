**`infer/new-element-edge`** in `apps/player/src/modules/episodes/episode.ts`:1

new dependency `module:player/episodes` → `module:player/playback` closes a cycle: module:player/episodes → module:player/playback → module:player/queue → module:player/episodes

```mermaid
flowchart LR
  n4cbfc7["module:player/episodes"]
  nda364d["module:player/playback"]
  nb6ae71["module:player/queue"]
  n4cbfc7 -.->|"new: episodes/episode.ts"| nda364d
  nda364d -->|"existing"| nb6ae71
  nb6ae71 -->|"existing"| n4cbfc7
  linkStyle 0 stroke:#d33,stroke-width:2px
```

- **Why:** Modules that depend on each other can no longer be understood, tested or moved separately.
- **Fix:** Move what `module:player/episodes` needs from `module:player/playback` (or the reverse) into a module both can import, or invert the dependency.
