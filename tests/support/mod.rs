//! A throwaway repo per test: write files, run the built `snout` binary, read its findings.
#![allow(dead_code)]

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

pub struct Repo {
    pub dir: PathBuf,
}

pub struct Run {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Run {
    pub fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.stdout)
            .unwrap_or_else(|e| panic!("not JSON ({e}):\n{}\n{}", self.stdout, self.stderr))
    }
}

impl Repo {
    /// A fresh directory under the target dir, named after the test.
    pub fn new(name: &str, files: &[(&str, &str)]) -> Repo {
        let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let repo = Repo { dir };
        for (path, text) in files {
            repo.write(path, text);
        }
        repo
    }

    /// A copy of a directory in this repository, so a test can change it.
    pub fn copy_of(name: &str, source: &str) -> Repo {
        let repo = Repo::new(name, &[]);
        let from = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(source);
        copy_dir(&from, &repo.dir);
        repo
    }

    pub fn write(&self, path: &str, text: &str) {
        let p = self.dir.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    pub fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.dir.join(path)).unwrap()
    }

    pub fn exists(&self, path: &str) -> bool {
        self.dir.join(path).exists()
    }

    fn command(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_snout"));
        // Each run parses from scratch unless a test asks for the cache.
        c.current_dir(&self.dir).env("SNOUT_NO_CACHE", "1");
        c
    }

    pub fn snout(&self, args: &[&str]) -> Run {
        finish(self.command().args(args).output().unwrap())
    }

    pub fn snout_cached(&self, args: &[&str]) -> Run {
        finish(
            self.command()
                .env_remove("SNOUT_NO_CACHE")
                .args(args)
                .output()
                .unwrap(),
        )
    }

    /// Run with `input` on stdin, the way an agent hook is called.
    pub fn snout_stdin(&self, args: &[&str], input: &str) -> Run {
        let mut child = self
            .command()
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        finish(child.wait_with_output().unwrap())
    }

    /// Findings as sorted `rule file:line severity` lines.
    pub fn findings(&self, args: &[&str]) -> Vec<String> {
        let mut all = vec!["sniff", "--format", "json"];
        all.extend_from_slice(args);
        let run = self.snout(&all);
        assert!(run.code == 0 || run.code == 1, "{}", run.stderr);
        lines(&run.json())
    }

    pub fn git(&self, args: &[&str]) {
        let out = Command::new("git")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(&self.dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// `git init` on a `main` branch with everything committed.
    pub fn commit_all(&self, message: &str) {
        if !self.exists(".git") {
            self.git(&["init", "-q", "-b", "main"]);
        }
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
    }
}

pub fn lines(v: &serde_json::Value) -> Vec<String> {
    let mut got: Vec<String> = v["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            format!(
                "{} {}:{} {}",
                f["rule"].as_str().unwrap(),
                f["file"].as_str().unwrap(),
                f["line"],
                f["severity"].as_str().unwrap()
            )
        })
        .collect();
    got.sort();
    got
}

fn finish(out: std::process::Output) -> Run {
    Run {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}
