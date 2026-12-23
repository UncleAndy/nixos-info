mod eval;
mod json;
mod parse;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use eval::{compare, Evaluator, Status};
use parse::{parse_aliases, parse_inputs, parse_package_lists, parse_system, Entry};

#[derive(Debug, Clone)]
struct Row {
    file: String,
    list: String,
    input: String,
    attr: String,
    locked_version: Option<String>,
    fresh_version: Option<String>,
    status: Status,
}

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let json_out = args.iter().any(|a| a == "--json");
    let mut dir = "tmp/nixos-sample".to_string();
    let mut limit: Option<usize> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--root" => { if let Some(v) = args.get(i + 1) { dir = v.clone(); i += 2; } else { i += 1; } }
            "--limit" => { if let Some(v) = args.get(i + 1) { limit = v.parse().ok(); i += 2; } else { i += 1; } }
            _ => { if !args[i].starts_with('-') { dir = args[i].clone(); } i += 1; }
        }
    }
    if let Err(e) = run(Path::new(&dir), json_out, limit) {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn run(dir: &Path, json_out: bool, limit: Option<usize>) -> Result<(), String> {
    let flake_text = read(&dir.join("flake.nix"))?;
    let lock_text = read(&dir.join("flake.lock"))?;
    let cfg_text = read(&dir.join("configuration.nix"))?;
    let home_text = read(&dir.join("home/andy.nix"))?;

    let inputs = parse_inputs(&flake_text);
    if inputs.is_empty() { return Err("no inputs parsed from flake.nix".into()); }
    let aliases = parse_aliases(&flake_text);
    let locked = json::locked_revisions(&lock_text)?;
    let system = parse_system(&flake_text);

    let mut entries: Vec<Entry> = parse_package_lists("configuration.nix", &cfg_text, &aliases);
    entries.extend(parse_package_lists("home/andy.nix", &home_text, &aliases));
    if let Some(n) = limit { entries.truncate(n); }
    if entries.is_empty() { return Err("no package entries parsed".into()); }

    // One batch eval per (input, locked/fresh revision) over all its attributes.
    let mut locked_batches: BTreeMap<String, BTreeMap<String, Result<eval::Meta, String>>> = BTreeMap::new();
    let mut fresh_batches: BTreeMap<String, BTreeMap<String, Result<eval::Meta, String>>> = BTreeMap::new();
    let mut ev = Evaluator::new(system);
    for name in entries.iter().map(|e| e.input.clone()).collect::<Vec<_>>().into_iter().collect::<std::collections::BTreeSet<_>>() {
        let (Some(input), Some(locked_rev)) = (inputs.get(&name), locked.get(&name)) else { continue };
        let attrs: Vec<String> = entries.iter().filter(|e| e.input == name).map(|e| e.attr.clone()).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
        locked_batches.insert(name.clone(), ev.batch(input, locked_rev, "locked", &attrs));
        if let Some((_, _, Some(fresh_ref))) = input.github() {
            if !fresh_ref.is_empty() { fresh_batches.insert(name, ev.batch(input, &fresh_ref, "fresh", &attrs)); }
        }
    }

    let mut rows: Vec<Row> = Vec::new();
    for e in &entries {
        let locked_meta = locked_batches.get(&e.input).and_then(|m| m.get(&e.attr));
        let fresh_meta = fresh_batches.get(&e.input).and_then(|m| m.get(&e.attr));
        let (l_ok, f_ok) = (locked_meta.and_then(|r| r.as_ref().ok()), fresh_meta.and_then(|r| r.as_ref().ok()));
        let status = match (locked_meta, fresh_meta) {
            (Some(Err(e)), _) | (Some(Ok(_)), Some(Err(e))) => Status::Error(e.clone()),
            (Some(Ok(l)), Some(Ok(f))) => compare(Some(l), Some(f)),
            _ => Status::Unknown,
        };
        rows.push(Row {
            file: e.file.clone(),
            list: e.list.clone(),
            input: e.input.clone(),
            attr: e.attr.clone(),
            locked_version: l_ok.and_then(|m| m.version.clone()),
            fresh_version: f_ok.and_then(|m| m.version.clone()),
            status,
        });
    }

    if json_out {
        print!("{}", rows_to_json(&rows));
        for line in update_hints(&rows) { eprintln!("{line}"); }
    } else {
        print_table(&rows);
    }
    Ok(())
}

/// Commands to apply the updates found. `flake.lock` pins revisions per
/// input, not per package, so the finest granularity is one input: updating
/// an input updates every package taken from it. There is no command that
/// updates a single package. Commands assume the standard config location
/// (/etc/nixos) and are run from that directory.
fn update_hints(rows: &[Row]) -> Vec<String> {
    let mut out = vec![
        String::new(),
        "Update commands (run from /etc/nixos; they modify flake.lock and rebuild the system):".to_string(),
        "  # all inputs: nix flake update && sudo nixos-rebuild switch".to_string(),
    ];
    let mut seen: Vec<&str> = Vec::new();
    for r in rows {
        if !matches!(r.status, Status::Updated | Status::Rebuilt) { continue; }
        if seen.contains(&r.input.as_str()) { continue; }
        seen.push(&r.input);
        out.push(format!("  # {}: nix flake update {} && sudo nixos-rebuild switch", r.input, r.input));
    }
    out.push("  # Note: updating an input updates ALL packages from it — a single package cannot be updated alone.".to_string());
    out
}

fn rows_to_json(rows: &[Row]) -> String {
    let mut s = String::from("[\n");
    for (i, r) in rows.iter().enumerate() {
        let st: String = match &r.status {
            Status::Updated => "\"updated\"".to_string(),
            Status::Rebuilt => "\"rebuilt\"".to_string(),
            Status::Current => "\"current\"".to_string(),
            Status::Unknown => "\"unknown\"".to_string(),
            Status::Error(_) => "\"error\"".to_string(),
        };
        let err_field = match &r.status { Status::Error(e) => format!(", \"error\": \"{}\"", json::json_escape(e)), _ => String::new() };
        let _ = i;
        s.push_str(&format!(
            "  {{\"file\": \"{}\", \"list\": \"{}\", \"input\": \"{}\", \"attr\": \"{}\", \"installed\": {}, \"available\": {}, \"status\": {}{}}}",
            json::json_escape(&r.file), json::json_escape(&r.list), json::json_escape(&r.input), json::json_escape(&r.attr),
            r.locked_version.as_ref().map(|v| format!("\"{}\"", json::json_escape(v))).unwrap_or_else(|| "null".into()),
            r.fresh_version.as_ref().map(|v| format!("\"{}\"", json::json_escape(v))).unwrap_or_else(|| "null".into()),
            st, err_field,
        ));
        if i + 1 < rows.len() { s.push(','); }
        s.push('\n');
    }
    s.push(']');
    s
}

fn print_table(rows: &[Row]) {
    println!("{:<28} {:<18} {:<14} {:<14} {}", "package", "input", "installed", "available", "status");
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for r in rows {
        let key = format!("{}:{}", r.input, r.attr);
        let n = seen.entry(key).or_insert(0);
        *n += 1;
        let dup = if *n > 1 { " (dup)" } else { "" };
        let st = match &r.status {
            Status::Updated => "updated".to_string(),
            Status::Rebuilt => "rebuilt".to_string(),
            Status::Current => "current".to_string(),
            Status::Unknown => "unknown".to_string(),
            Status::Error(e) => format!("error: {e}"),
        };
        println!("{:<28} {:<18} {:<14} {:<14} {}{}", r.attr, r.input, r.locked_version.as_deref().unwrap_or("-"), r.fresh_version.as_deref().unwrap_or("-"), st, dup);
    }
    let updated = rows.iter().filter(|r| matches!(r.status, Status::Updated)).count();
    let rebuilt = rows.iter().filter(|r| matches!(r.status, Status::Rebuilt)).count();
    let current = rows.iter().filter(|r| matches!(r.status, Status::Current)).count();
    let unknown = rows.iter().filter(|r| matches!(r.status, Status::Unknown)).count();
    let errors = rows.iter().filter(|r| matches!(r.status, Status::Error(_))).count();
    println!("\n{} entries: {} updated, {} rebuilt, {} current, {} unknown, {} errors", rows.len(), updated, rebuilt, current, unknown, errors);
    for line in update_hints(rows) { println!("{line}"); }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_hints_lists_only_changed_inputs() {
        let mk = |input: &str, status: Status| Row {
            file: String::new(), list: String::new(), input: input.into(), attr: "vim".into(),
            locked_version: None, fresh_version: None, status,
        };
        let rows = vec![
            mk("nixpkgs", Status::Updated),
            mk("nixpkgs", Status::Rebuilt),
            mk("nixpkgs-unstable", Status::Current),
            mk("hermes-agent", Status::Unknown),
        ];
        let hints = update_hints(&rows);
        assert!(hints.iter().any(|h| h.contains("nix flake update && sudo nixos-rebuild switch")));
        assert_eq!(hints.iter().filter(|h| h.contains("nix flake update nixpkgs && sudo nixos-rebuild switch")).count(), 1);
        assert!(!hints.iter().any(|h| h.contains("--flake")));
        assert!(!hints.iter().any(|h| h.contains("nixpkgs-unstable")));
        assert!(hints.iter().any(|h| h.contains("single package cannot be updated alone")));
    }
}
