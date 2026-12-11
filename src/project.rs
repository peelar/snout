//! Load config, scan files, build the graph.

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::Result;

use crate::config::{self, Config};
use crate::elements::Elements;
use crate::graph::Graph;
use crate::scan;

pub struct Project {
    pub root: PathBuf,
    pub config_path: Option<PathBuf>,
    pub config: Config,
    pub graph: Graph,
    pub timings: Vec<(&'static str, u128)>,
}

impl Project {
    pub fn load(cwd: &Path, config_override: Option<&Path>) -> Result<Project> {
        let config_path = match config_override {
            Some(p) => Some(p.to_path_buf()),
            None => config::find_config(cwd),
        };
        let (root, config) = match &config_path {
            Some(p) => {
                // The config's folder is the root, unless we run outside it (a shared config file).
                let dir = std::fs::canonicalize(p.parent().unwrap())?;
                let cwd = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
                let root = if cwd.starts_with(&dir) { dir } else { cwd };
                (root, config::load(p)?)
            }
            None => (cwd.to_path_buf(), Config::default()),
        };
        crate::rules::check_examples(&config)?;
        Self::from_config(root, config_path, config)
    }

    pub fn from_config(
        root: PathBuf,
        config_path: Option<PathBuf>,
        config: Config,
    ) -> Result<Project> {
        let mut timings = Vec::new();
        let t = Instant::now();
        let elements = Elements::compile(&config.elements)?;
        let set = scan::list_files(&root, &config)?;
        timings.push(("walk", t.elapsed().as_millis()));

        // Cache: reuse facts of unchanged files; reuse resolutions when no file was added or
        // removed and no package.json / tsconfig changed.
        let t = Instant::now();
        let cache = if std::env::var_os("SNOUT_NO_CACHE").is_some() {
            None
        } else {
            crate::cache::load(&root)
        };
        let world = crate::cache::world_key(&set);
        let mut reuse_res: Vec<Option<Vec<(crate::graph::Target, bool)>>> =
            vec![None; set.files.len()];
        let mut to_parse = Vec::new();
        let mut facts: Vec<Option<scan::FileFacts>> = vec![None; set.files.len()];
        let same_world = cache.as_ref().is_some_and(|c| c.world == world);
        let mut cached = cache.map(|c| c.files).unwrap_or_default();
        for (i, f) in set.files.iter().enumerate() {
            match cached.remove(f) {
                Some(e) if e.meta == set.meta[i] => {
                    if same_world {
                        reuse_res[i] = Some(e.resolutions);
                    }
                    facts[i] = Some(e.facts);
                }
                _ => to_parse.push(i),
            }
        }
        let parsed = scan::parse_all(
            &root,
            &to_parse
                .iter()
                .map(|&i| set.files[i].clone())
                .collect::<Vec<_>>(),
        );
        let reparsed = !to_parse.is_empty();
        for (k, i) in to_parse.into_iter().enumerate() {
            facts[i] = Some(parsed[k].clone());
        }
        let facts: Vec<scan::FileFacts> = facts.into_iter().map(|f| f.unwrap()).collect();
        timings.push(("parse", t.elapsed().as_millis()));
        let t = Instant::now();
        let graph = Graph::build_with(&root, facts, elements, Some(&reuse_res));
        timings.push(("resolve", t.elapsed().as_millis()));
        if reparsed || !same_world {
            let _ = crate::cache::save(&root, &set, &graph, world);
        }
        Ok(Project {
            root,
            config_path,
            config,
            graph,
            timings,
        })
    }
}
