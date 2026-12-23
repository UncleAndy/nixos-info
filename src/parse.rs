use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Input {
    pub name: String,
    pub url: String,
}

impl Input {
    /// ("owner", "repo", Some("ref")) for github: URLs, else None
    pub fn github(&self) -> Option<(String, String, Option<String>)> {
        let rest = self.url.strip_prefix("github:")?;
        let mut parts = rest.split('/');
        let owner = parts.next()?.to_string();
        let repo = parts.next()?.to_string();
        let r = parts.next().map(|s| s.to_string());
        if parts.next().is_some() { return None; }
        Some((owner, repo, r))
    }
    pub fn is_nixpkgs(&self) -> bool {
        self.github().map(|(_, repo, _)| repo == "nixpkgs").unwrap_or(false)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub file: String,
    pub list: String,
    pub input: String,
    pub attr: String,
}

/// Skip a string starting at `start` (quote char in `b[start]`), return index after it.
fn skip_string(b: &[u8], start: usize) -> usize {
    let q = b[start];
    let mut i = start + 1;
    while i < b.len() {
        if q == b'"' && b[i] == b'\\' { i += 2; continue; }
        if b[i] == q { return i + 1; }
        i += 1;
    }
    i
}

/// Find matching close bracket for `[`/`{` at `open`, skipping strings and `#` comments.
fn match_bracket(text: &str, open: usize) -> Option<usize> {
    let b = text.as_bytes();
    let open_c = b[open];
    let close_c = if open_c == b'[' { b']' } else { b'}' };
    let mut depth = 0usize;
    let mut i = open;
    while i < b.len() {
        match b[i] {
            b'#' => { while i < b.len() && b[i] != b'\n' { i += 1; } }
            b'"' | b'\'' => { i = skip_string(b, i); continue; }
            c if c == open_c => { depth += 1; i += 1; }
            c if c == close_c => { depth -= 1; i += 1; if depth == 0 { return Some(i - 1); } }
            _ => i += 1,
        }
    }
    None
}

/// Remove `#` comments (outside strings) from a snippet.
fn strip_comments(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'#' => { while i < b.len() && b[i] != b'\n' { i += 1; } }
            b'"' | b'\'' => { let j = skip_string(b, i); out.push_str(&text[i..j]); i = j; }
            _ => { out.push(b[i] as char); i += 1; }
        }
    }
    out
}

fn is_ident_start(c: char) -> bool { c.is_alphabetic() || c == '_' }
fn is_ident_char(c: char) -> bool { c.is_alphanumeric() || matches!(c, '_' | '-' | '\'') }

fn tokenize(text: &str) -> Vec<String> {
    text.split_whitespace().map(|s| s.trim_end_matches(',').to_string()).collect()
}

fn resolve_with_alias(alias: &BTreeMap<String, String>, prefix: &str) -> String {
    alias.get(prefix).cloned().unwrap_or_else(|| prefix.to_string())
}

fn parse_entry(raw: &str, with_target: Option<&str>, alias: &BTreeMap<String, String>) -> Option<Entry> {
    let token = raw.trim().trim_end_matches(',');
    if token.is_empty() || token == "with" { return None; }
    // <input>.packages.${pkgs.system}.<attr>
    if let Some(rest) = token.split_once(".packages.${") {
        let (input, tail) = rest;
        // tail looks like: pkgs.system}.desktop
        if let Some(attr) = tail.split("}.").nth(1) {
            return Some(Entry { file: String::new(), list: String::new(), input: input.to_string(), attr: attr.to_string() });
        }
        return None;
    }
    if let Some((head, attr)) = token.split_once('.') {
        if is_ident_start(head.chars().next().unwrap_or(' ')) {
            if alias.contains_key(head) {
                return Some(Entry { file: String::new(), list: String::new(), input: resolve_with_alias(alias, head), attr: attr.to_string() });
            }
            // dotted name under `with pkgs;` (e.g. jetbrains.goland) belongs to the with-target
            if let Some(w) = with_target {
                return Some(Entry { file: String::new(), list: String::new(), input: resolve_with_alias(alias, w), attr: token.to_string() });
            }
            return Some(Entry { file: String::new(), list: String::new(), input: resolve_with_alias(alias, head), attr: attr.to_string() });
        }
    }
    // bare name under `with pkgs;`
    if let Some(w) = with_target {
        if is_ident_start(token.chars().next().unwrap_or(' ')) && token.chars().all(is_ident_char) {
            return Some(Entry { file: String::new(), list: String::new(), input: resolve_with_alias(alias, w), attr: token.to_string() });
        }
    }
    None
}

fn find_with_before(text: &str, open: usize) -> Option<String> {
    let start = open.saturating_sub(40);
    let pre = &text[start..open];
    let pos = pre.rfind("with")?;
    let after = pre[pos + 4..].trim_start();
    let ident: String = after.chars().take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '-').collect();
    if ident.is_empty() { None } else { Some(ident) }
}

fn parse_list_body(body: &str, file: &str, list: &str, alias: &BTreeMap<String, String>, initial_with: Option<String>) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut with_target: Option<String> = initial_with;
    let mut toks = tokenize(&strip_comments(body)).into_iter().peekable();
    while let Some(tok) = toks.next() {
        if tok == "with" {
            if let Some(next) = toks.next() { with_target = Some(next.trim_end_matches(';').to_string()); }
            continue;
        }
        if tok.ends_with(';') { continue; }
        if let Some(mut e) = parse_entry(&tok, with_target.as_deref(), alias) {
            e.file = file.to_string();
            e.list = list.to_string();
            out.push(e);
        }
    }
    out
}

fn extract_list(text: &str, marker: &str, file: &str, list: &str, alias: &BTreeMap<String, String>) -> Vec<Entry> {
    let Some(pos) = text.find(marker) else { return vec![] };
    let Some(open) = text[pos..].find('[').map(|o| pos + o) else { return vec![] };
    let Some(close) = match_bracket(text, open) else { return vec![] };
    parse_list_body(&text[open + 1..close], file, list, alias, find_with_before(text, open))
}

/// Find `packages =` inside the user block starting at `users.users`.
fn extract_user_packages(text: &str, file: &str, alias: &BTreeMap<String, String>) -> Vec<Entry> {
    let Some(start) = text.find("users.users") else { return vec![] };
    let window = &text[start..start.saturating_add(4000).min(text.len())];
    let Some(pk) = window.find("packages") else { return vec![] };
    let Some(open_rel) = window[pk..].find('[') else { return vec![] };
    let open = start + pk + open_rel;
    let Some(close) = match_bracket(text, open) else { return vec![] };
    parse_list_body(&text[open + 1..close], file, "users.users.*.packages", alias, find_with_before(text, open))
}

pub fn parse_package_lists(file: &str, text: &str, alias: &BTreeMap<String, String>) -> Vec<Entry> {
    let mut out = extract_list(text, "environment.systemPackages", file, "environment.systemPackages", alias);
    out.extend(extract_user_packages(text, file, alias));
    out.extend(extract_list(text, "home.packages", file, "home.packages", alias));
    out
}

/// Parse `inputs = { ... }` entries: `name.url = "..."` or `name = { url = "..."; ... }`.
pub fn parse_inputs(text: &str) -> BTreeMap<String, Input> {
    let mut out = BTreeMap::new();
    let Some(pos) = text.find("inputs") else { return out };
    let Some(open) = text[pos..].find('{').map(|o| pos + o) else { return out };
    let Some(close) = match_bracket(text, open) else { return out };
    let body = &text[open + 1..close];
    let b = body.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        // skip whitespace/comments
        while i < b.len() && (b[i].is_ascii_whitespace() || b[i] == b'#') { if b[i] == b'#' { while i < b.len() && b[i] != b'\n' { i += 1; } } else { i += 1; } }
        if i >= b.len() { break; }
        if !is_ident_start(b[i] as char) { i += 1; continue; }
        let start = i;
        while i < b.len() && is_ident_char(b[i] as char) { i += 1; }
        let name = &body[start..i];
        // look ahead for `.url = "..."` or `= { ... url = "..." ... }`
        let rest = &body[i..];
        if let Some(dot) = rest.find(".url") {
            if let Some(q) = rest[dot..].find('"') {
                let end = rest[dot + q + 1..].find('"').unwrap_or(0);
                out.insert(name.to_string(), Input { name: name.to_string(), url: rest[dot + q + 1..dot + q + 1 + end].to_string() });
                i += dot + q + 1 + end + 1;
                continue;
            }
        }
        if let Some(eq) = rest.find('=') {
            let after = &rest[eq + 1..];
            if after.trim_start().starts_with('{') {
                let brace = i + eq + 1 + after.find('{').unwrap();
                if let Some(end_b) = match_bracket(body, brace) {
                    let inner = &body[brace + 1..end_b];
                    if let Some(u) = inner.find("url") {
                        if let Some(q) = inner[u..].find('"') {
                            let e2 = inner[u + q + 1..].find('"').unwrap_or(0);
                            out.insert(name.to_string(), Input { name: name.to_string(), url: inner[u + q + 1..u + q + 1 + e2].to_string() });
                        }
                    }
                    i = end_b + 1;
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}

/// Map alias -> input from `X = import Y` occurrences in flake.nix.
pub fn parse_aliases(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut rest = text;
    while let Some(pos) = rest.find("= import") {
        let before = &rest[..pos];
        let after = &rest[pos + "= import".len()..];
        let alias = {
            let b = before.trim_end();
            let b = b.strip_suffix('=').unwrap_or(b).trim_end();
            let run: String = b.chars().rev().take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '-').collect();
            run.chars().rev().collect::<String>()
        };
        let after_t = after.trim_start();
        let target: String = after_t.chars().take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '-').collect();
        if !alias.is_empty() && !target.is_empty() { out.insert(alias, target.clone()); }
        rest = &after_t[target.len()..];
    }
    out
}

pub fn parse_system(text: &str) -> String {
    if let Some(pos) = text.find("system = \"") {
        let rest = &text[pos + "system = \"".len()..];
        if let Some(end) = rest.find('"') { return rest[..end].to_string(); }
    }
    "x86_64-linux".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lists_with_prefixes_and_with() {
        let alias: BTreeMap<String, String> = [("pkgs".into(), "nixpkgs".into()), ("pkgs-unstable".into(), "nixpkgs-unstable".into())].into_iter().collect();
        let cfg = r#"
environment.systemPackages = [
  pkgs.vim
  pkgs-unstable.yt-dlp
  pkgs.gnomeExtensions.dash-to-dock
  hermes-agent.packages.${pkgs.system}.desktop
];
users.users."andy" = { packages = with pkgs; [ google-chrome jetbrains.goland ]; };
"#;
        let home = "home.packages = with pkgs; [ htop python314Packages.deemix ];";
        let mut e = parse_package_lists("configuration.nix", cfg, &alias);
        e.extend(parse_package_lists("home/andy.nix", home, &alias));
        assert_eq!(e.len(), 8);
        assert_eq!((e[0].input.as_str(), e[0].attr.as_str()), ("nixpkgs", "vim"));
        assert_eq!((e[1].input.as_str(), e[1].attr.as_str()), ("nixpkgs-unstable", "yt-dlp"));
        assert_eq!((e[3].input.as_str(), e[3].attr.as_str()), ("hermes-agent", "desktop"));
        assert_eq!((e[4].input.as_str(), e[4].attr.as_str()), ("nixpkgs", "google-chrome"));
        assert_eq!((e[7].input.as_str(), e[7].attr.as_str()), ("nixpkgs", "python314Packages.deemix"));
    }
    #[test]
    fn inputs_and_aliases() {
        let f = r#"inputs = { nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.05"; hauler-dj = { url = "path:/home/andy/projects/RUST/Hauler-DJ-Platform"; inputs.nixpkgs.follows = "nixpkgs"; }; }; outputs = { ... }: let pkgs = import nixpkgs { system = "x86_64-linux"; }; in {}"#;
        let inputs = parse_inputs(f);
        assert_eq!(inputs["nixpkgs"].url, "github:NixOS/nixpkgs/nixos-26.05");
        assert_eq!(inputs["hauler-dj"].url, "path:/home/andy/projects/RUST/Hauler-DJ-Platform");
        assert_eq!(parse_aliases(f)["pkgs"], "nixpkgs");
    }
}
