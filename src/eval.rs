use std::collections::BTreeMap;
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::Instant;

use crate::json::{parse_json, Value};
use crate::parse::Input;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Meta {
    pub version: Option<String>,
    pub drv_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Updated,
    Rebuilt,
    Current,
    Unknown,
    Error(String),
}

pub fn compare(locked: Option<&Meta>, fresh: Option<&Meta>) -> Status {
    let (Some(l), Some(f)) = (locked, fresh) else {
        return Status::Unknown;
    };
    match (&l.version, &f.version) {
        (Some(a), Some(b)) if a != b => Status::Updated,
        _ => {
            // Same version (or no version on either side): only a drvPath
            // change distinguishes a rebuild from an unchanged package.
            if l.drv_path != f.drv_path { Status::Rebuilt } else { Status::Current }
        }
    }
}

/// One `nix eval` for many attributes of one input at one revision.
/// The nixpkgs import happens once; each attribute is guarded so a missing
/// or non-attribute entry yields nulls instead of failing the whole batch.
fn batch_expr(input: &Input, rev_ref: &str, attrs: &[String], system: &str) -> String {
    let (owner, repo, _) = input.github().unwrap();
    let items: Vec<String> = attrs
        .iter()
        .map(|a| format!("  \"{}\" = meta ({} or {{}});", a, attr_expr(input, a)))
        .collect();
    let prelude = if input.is_nixpkgs() {
        format!(
            "let pkgs = import (builtins.getFlake \"github:{owner}/{repo}/{rev_ref}\") {{ system = \"{system}\"; config.allowUnfree = true; }};",
            owner = owner, repo = repo, rev_ref = rev_ref, system = system
        )
    } else {
        format!(
            "let base = (builtins.getFlake \"github:{owner}/{repo}/{rev_ref}\").packages.\"{system}\";",
            owner = owner, repo = repo, rev_ref = rev_ref, system = system
        )
    };
    format!(
        "{prelude}\n    meta = a: if builtins.isAttrs a then {{ version = a.version or null; drvPath = a.drvPath or null; }} else {{ version = null; drvPath = null; }};\n  in {{\n{}\n  }}",
        items.join("\n")
    )
}

fn attr_expr(input: &Input, attr: &str) -> String {
    if input.is_nixpkgs() {
        format!("pkgs.{attr}")
    } else {
        format!("base.{attr}")
    }
}

fn eval_batch(input: &Input, rev_ref: &str, kind: &str, attrs: &[String], system: &str) -> BTreeMap<String, Result<Meta, String>> {
    let mut results: BTreeMap<String, Result<Meta, String>> = BTreeMap::new();
    let expr = batch_expr(input, rev_ref, attrs, system);
    // stderr is inherited on purpose: on a cold cache `builtins.getFlake`
    // downloads the flake source from the network, which can take minutes.
    // Inheriting stderr shows nix's own progress live instead of hanging
    // silently behind a captured pipe.
    eprintln!(
        "[nixos-info] {kind}: evaluating {} @ github:{}/{} ({} attrs) — fetching source/evaluating, no packages are built…",
        input.name,
        input.github().map(|(o, r, _)| format!("{o}/{r}")).unwrap_or_default(),
        rev_ref,
        attrs.len()
    );
    let started = Instant::now();
    let mut child = match Command::new("nix")
        .args(["eval", "--impure", "--json", "--expr", &expr])
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            for a in attrs { results.insert(a.clone(), Err(format!("spawn nix eval: {e}"))); }
            return results;
        }
    };
    let mut stdout = String::new();
    if let Some(mut pipe) = child.stdout.take() {
        let _ = pipe.read_to_string(&mut stdout);
    }
    let status = child.wait();
    eprintln!(
        "[nixos-info] {kind}: {} @ {} done in {:.1}s",
        input.name, rev_ref, started.elapsed().as_secs_f64()
    );
    match status {
        Ok(s) if s.success() => {}
        Ok(_) => {
            let msg = "nix eval failed".to_string();
            for a in attrs { results.insert(a.clone(), Err(msg.clone())); }
            return results;
        }
        Err(e) => {
            for a in attrs { results.insert(a.clone(), Err(format!("wait nix eval: {e}"))); }
            return results;
        }
    }
    let v = match parse_json(&stdout) {
        Ok(v) => v,
        Err(e) => {
            for a in attrs { results.insert(a.clone(), Err(format!("bad eval JSON: {e}"))); }
            return results;
        }
    };
    for a in attrs {
        let meta = v.get(a).map(|m| Meta {
            version: m.get("version").and_then(Value::as_str).map(|s| s.to_string()),
            drv_path: m.get("drvPath").and_then(Value::as_str).map(|s| s.to_string()),
        });
        match meta {
            Some(m) if m.version.is_some() || m.drv_path.is_some() => { results.insert(a.clone(), Ok(m)); }
            _ => { results.insert(a.clone(), Err(format!("no version/drvPath for {a}"))); }
        }
    }
    results
}

pub struct Evaluator {
    pub system: String,
    cache: BTreeMap<(String, String), BTreeMap<String, Result<Meta, String>>>,
}

impl Evaluator {
    pub fn new(system: String) -> Self { Self { system, cache: BTreeMap::new() } }

    /// Evaluate all `attrs` of `input` at `github:owner/repo/<rev_or_ref>`.
    /// One `nix eval` per (input, revision); repeated calls reuse the cache.
    pub fn batch(&mut self, input: &Input, rev_ref: &str, kind: &str, attrs: &[String]) -> BTreeMap<String, Result<Meta, String>> {
        let key = (input.name.clone(), rev_ref.to_string());
        if let Some(c) = self.cache.get(&key) { return c.clone(); }
        let r = eval_batch(input, rev_ref, kind, attrs, &self.system);
        self.cache.insert(key, r.clone());
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compare_rules() {
        let m = |v: Option<&str>, d: Option<&str>| Meta { version: v.map(|s| s.into()), drv_path: d.map(|s| s.into()) };
        assert_eq!(compare(Some(&m(Some("1"), Some("a"))), Some(&m(Some("2"), Some("a")))), Status::Updated);
        assert_eq!(compare(Some(&m(Some("1"), Some("a"))), Some(&m(Some("1"), Some("b")))), Status::Rebuilt);
        assert_eq!(compare(Some(&m(None, Some("a"))), Some(&m(None, Some("b")))), Status::Rebuilt);
        assert_eq!(compare(Some(&m(None, Some("a"))), Some(&m(None, Some("a")))), Status::Current);
        assert_eq!(compare(None, Some(&m(Some("1"), Some("a")))), Status::Unknown);
    }
    #[test]
    fn batch_expr_shape() {
        let input = Input { name: "nixpkgs".into(), url: "github:NixOS/nixpkgs/nixos-26.05".into() };
        let e = batch_expr(&input, "2efa67f", &["vim".into(), "jetbrains.goland".into()], "x86_64-linux");
        assert!(e.contains("builtins.getFlake \"github:NixOS/nixpkgs/2efa67f\""));
        assert!(e.contains("\"vim\" = meta (pkgs.vim or {});"));
        assert!(e.contains("\"jetbrains.goland\" = meta (pkgs.jetbrains.goland or {});"));
    }
}
