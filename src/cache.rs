//! On-disk cache of parsed facts and resolutions: `.snout/cache.bin` (do not commit it).

use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::graph::{Graph, Target};
use crate::scan::{FileFacts, FileSet};

const VERSION: u32 = 3; // bump when FileFacts changes shape
const FILE: &str = ".snout/cache.bin";

#[derive(Serialize, Deserialize)]
pub struct Entry {
    pub meta: (u128, u64),
    pub facts: FileFacts,
    pub resolutions: Vec<(Target, bool)>,
}

#[derive(Serialize, Deserialize)]
pub struct Cache {
    pub version: u32,
    pub tool: String,
    pub world: u64,
    pub files: HashMap<String, Entry>,
}

/// Changes when a file is added or removed or a resolution input changes.
pub fn world_key(set: &FileSet) -> u64 {
    let mut h = xxhash_rust::xxh3::Xxh3::new();
    for f in &set.files {
        h.update(f.as_bytes());
        h.update(b"\0");
    }
    for (p, m) in &set.resolution_inputs {
        h.update(p.as_bytes());
        h.update(&m.to_le_bytes());
    }
    h.digest()
}

/// Identifies the binary, so a rebuilt snout never reads facts an older build extracted.
fn tool_id() -> String {
    let exe = std::env::current_exe()
        .ok()
        .and_then(|p| std::fs::metadata(p).ok());
    let stamp = exe
        .map(|m| {
            (
                m.len(),
                m.modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0),
            )
        })
        .unwrap_or((0, 0));
    format!("{}-{}-{}", env!("CARGO_PKG_VERSION"), stamp.0, stamp.1)
}

pub fn load(root: &Path) -> Option<Cache> {
    let bytes = std::fs::read(root.join(FILE)).ok()?;
    let c: Cache = bincode::deserialize(&bytes).ok()?;
    (c.version == VERSION && c.tool == tool_id()).then_some(c)
}

pub fn save(root: &Path, set: &FileSet, g: &Graph, world: u64) -> anyhow::Result<()> {
    let res = g.resolutions();
    let files = set
        .files
        .iter()
        .enumerate()
        .map(|(i, f)| {
            (
                f.clone(),
                Entry {
                    meta: set.meta[i],
                    facts: g.files[i].clone(),
                    resolutions: res[i].clone(),
                },
            )
        })
        .collect();
    let c = Cache {
        version: VERSION,
        tool: tool_id(),
        world,
        files,
    };
    let dir = root.join(".snout");
    std::fs::create_dir_all(&dir)?;
    let gi = dir.join(".gitignore");
    if !gi.exists() {
        std::fs::write(gi, "cache.bin\n")?;
    }
    let tmp = dir.join(format!("cache.bin.{}", std::process::id()));
    std::fs::write(&tmp, bincode::serialize(&c)?)?;
    std::fs::rename(tmp, root.join(FILE))?;
    Ok(())
}
